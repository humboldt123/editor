//! Putting media on the timeline and cutting it: what a drop from Finder
//! does, trimming that stops where the footage does and closes (or makes)
//! room for the clips after it, and a project length that follows the clips
//! (`fit_length`). All plain functions on a scene, shared by the editor and
//! `cutout add`.

use crate::library::{new_track, slug, MediaKind};
use crate::probe;
use crate::scene::{Layer, LayerKind, Scene};
use anyhow::{anyhow, bail, Context, Result};
use serde_json::json;
use std::path::{Path, PathBuf};

const EPS: f32 = 1e-3;
/// How long a photo stays up.
pub const PHOTO_SECS: f32 = 3.0;
/// Sound at least this long is a song, not an effect.
const SONG_SECS: f32 = 20.0;

fn ms(t: f32) -> f32 {
    (t * 1000.0).round() / 1000.0
}

// ------------------------------------------------------------ media files

/// A file ready to go on a timeline.
#[derive(Clone, Debug)]
pub struct Item {
    /// As the scene will name it: relative to the root, or absolute.
    pub path: String,
    pub name: String,
    pub kind: MediaKind,
    pub w: f32,
    pub h: f32,
    pub secs: f32,
    pub fps: f32,
    pub has_audio: bool,
    /// "HDR (HLG)" when its colors get converted.
    pub color: Option<&'static str>,
}

/// Can this file be dropped in?
pub fn importable(p: &Path) -> bool {
    MediaKind::of(p).is_some() || needs_converting(p)
}

fn ext(p: &Path) -> String {
    p.extension().map_or(String::new(), |e| e.to_string_lossy().to_lowercase())
}
fn needs_converting(p: &Path) -> bool {
    matches!(ext(p).as_str(), "heic" | "heif" | "webp" | "tif" | "tiff" | "avif" | "bmp")
}

/// Look at a file (and convert a photo the renderer can't read, like an
/// iPhone's HEIC, into assets/images). Slow enough to want a thread.
/// Files stay where they are: the scene points at them.
pub fn prepare(root: &Path, src: &Path) -> Result<Item> {
    let mut p = src.to_path_buf();
    let photo = matches!(MediaKind::of(src), Some(MediaKind::Image));
    if needs_converting(src) || (photo && wide_photo(src)) {
        p = convert(root, src)?;
    }
    let kind = MediaKind::of(&p).ok_or_else(|| anyhow!("can't read {} files", ext(src)))?;
    let rel = p.strip_prefix(root).unwrap_or(&p).display().to_string();
    let name = src.file_stem().map_or("clip".into(), |s| s.to_string_lossy().to_string());
    let mut it = Item { path: rel, name, kind, w: 0.0, h: 0.0, secs: PHOTO_SECS, fps: 30.0, has_audio: false, color: None };
    if kind == MediaKind::Image {
        let (w, h) = probe::image_size(&p)?;
        (it.w, it.h) = (w as f32, h as f32);
        return Ok(it);
    }
    let m = probe::media(&p)?;
    if m.duration <= 0.0 {
        bail!("{} has no length", src.display());
    }
    (it.w, it.h, it.fps, it.has_audio) = (m.w as f32, m.h as f32, m.fps, m.has_audio);
    it.color = m.color_label();
    // whole milliseconds, rounded down so the last frame is a real one
    it.secs = (m.duration * 1000.0).floor() as f32 / 1000.0;
    if m.w == 0 {
        it.kind = MediaKind::Audio;
    }
    Ok(it)
}

/// A photo in Display P3 (iPhones, Mac screenshots): its colors need converting.
fn wide_photo(p: &Path) -> bool {
    std::process::Command::new("sips").args(["-g", "profile"]).arg(p).output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("P3"))
}

/// Through macOS's own `sips`, to sRGB. Reused if it was converted before.
fn convert(root: &Path, src: &Path) -> Result<PathBuf> {
    let dir = root.join("assets/images");
    std::fs::create_dir_all(&dir)?;
    let stem = src.file_stem().map_or("photo".into(), |s| s.to_string_lossy().to_string());
    // photos as JPEG; anything that may be see-through as PNG
    let to = if matches!(ext(src).as_str(), "heic" | "heif" | "jpg" | "jpeg") { "jpg" } else { "png" };
    let mtime = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let mut out = dir.join(format!("{stem}.{to}"));
    let mut n = 2;
    while out.exists() {
        // the converted copy carries the original's date
        if out != src && mtime(&out) == mtime(src) {
            return Ok(out);
        }
        out = dir.join(format!("{stem}_{n}.{to}"));
        n += 1;
    }
    sips(src, &out, to)?;
    if let (Ok(f), Some(t)) = (std::fs::File::options().write(true).open(&out), mtime(src)) {
        let _ = f.set_modified(t);
    }
    Ok(out)
}

/// What a photo has to be converted to before the renderer can show it right (None: nothing).
pub fn photo_ext(src: &Path) -> Option<&'static str> {
    let e = ext(src);
    let jpg = matches!(e.as_str(), "heic" | "heif" | "jpg" | "jpeg");
    let photo = MediaKind::of(src) == Some(MediaKind::Image);
    (needs_converting(src) || (photo && wide_photo(src))).then_some(if jpg { "jpg" } else { "png" })
}

/// Convert a photo to `out` ("jpg" or "png"), in sRGB.
pub(crate) fn sips(src: &Path, out: &Path, to: &str) -> Result<()> {
    let mut c = std::process::Command::new("sips");
    c.args(["-s", "format", if to == "jpg" { "jpeg" } else { "png" }]);
    if to == "jpg" {
        c.args(["-s", "formatOptions", "92"]);
    }
    c.args(["-m", "/System/Library/ColorSync/Profiles/sRGB Profile.icc"]).arg(src).arg("--out").arg(out);
    let o = c.output().context("running sips")?;
    if !o.status.success() || !out.is_file() {
        bail!("couldn't convert {}: {}", src.display(), String::from_utf8_lossy(&o.stderr).trim());
    }
    Ok(())
}

/// A canvas for a w x h video: its shape, no bigger than 1080p, even sides.
pub fn canvas_for(w: f32, h: f32) -> (u32, u32) {
    let k = (1080.0 / w.min(h).max(1.0)).min(1.0);
    let even = |v: f32| (((v * k) / 2.0).round() as u32 * 2).max(2);
    (even(w), even(h))
}

/// The usual frame rate nearest to a clip's (a slow-motion 240 plays at 30).
pub fn fps_for(fps: f32) -> f32 {
    if fps > 61.0 {
        return 30.0;
    }
    [24.0, 25.0, 30.0, 50.0, 60.0].into_iter().min_by(|a: &f32, b: &f32| (a - fps).abs().total_cmp(&(b - fps).abs())).unwrap()
}

/// Give an empty scene the first video's (else photo's) shape and frame rate.
pub fn match_first(s: &mut Scene, root: &Path, items: &[Item]) {
    let first = |k| items.iter().find(|i| i.kind == k);
    let Some(it) = first(MediaKind::Video).or_else(|| first(MediaKind::Image)) else { return };
    let (w, h) = canvas_for(it.w, it.h);
    resize_canvas(s, root, w, h);
    if it.kind == MediaKind::Video {
        s.fps = fps_for(it.fps);
    }
}

// ------------------------------------------------------------ placing

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Where {
    /// After the last clip of the main track.
    End,
    /// Between the main track's clips at t; the later ones move over.
    Insert { t: f32 },
    /// On this track at t if it's free there, else on a new one above it.
    Track { track: u32, t: f32 },
    /// Above everything at t, smaller for photos, centered at `at`.
    Over { t: f32, at: Option<[f32; 2]> },
}

fn footage(l: &Layer) -> bool {
    matches!(l.kind, LayerKind::Baked(_) | LayerKind::Image(_) | LayerKind::Comp(_))
}
fn is_song(l: &Layer) -> bool {
    matches!(&l.kind, LayerKind::Audio(a) if a.bus == crate::mix::Bus::Music)
}
/// Backdrops and captions: they last as long as the scene does.
fn backdrop(l: &Layer) -> bool {
    matches!(l.kind, LayerKind::Solid(_) | LayerKind::Captions(_) | LayerKind::Adjustment(_) | LayerKind::Shader(_))
}

pub fn has_footage(s: &Scene) -> bool {
    s.layers.iter().any(footage)
}

/// The track the video is cut on: the one with the most footage.
pub fn main_track(s: &Scene) -> Option<u32> {
    let mut best: Option<(u32, f32)> = None;
    for t in 0..s.track_count() {
        let len: f32 = (0..s.layers.len()).filter(|&i| s.track_of(i) == t && footage(&s.layers[i])).map(|i| s.layers[i].end(s.duration) - s.layers[i].t_in).sum();
        if len > 0.0 && best.is_none_or(|b| len > b.1 + EPS) {
            best = Some((t, len));
        }
    }
    best.map(|b| b.0)
}

fn on_track(s: &Scene, t: u32) -> Vec<usize> {
    let mut v: Vec<usize> = (0..s.layers.len()).filter(|&i| s.track_of(i) == t).collect();
    v.sort_by(|&a, &b| s.layers[a].t_in.total_cmp(&s.layers[b].t_in));
    v
}

/// Put items on the timeline, in order. Sound goes on tracks of its own.
/// Returns the new layers.
pub fn place(s: &mut Scene, items: &[Item], at: Where) -> Vec<usize> {
    s.normalize_tracks();
    let first = !has_footage(s);
    if first && items.iter().any(|i| i.kind != MediaKind::Audio) {
        follow_clips(s);
    }
    let mut at = at;
    let mut out = vec![];
    for it in items {
        if it.kind == MediaKind::Audio {
            out.push(place_sound(s, it, at));
            continue;
        }
        let (t, track) = match at {
            Where::End | Where::Insert { .. } => {
                let track = main_track(s).unwrap_or_else(|| {
                    // the first clip: above the backdrop, under the captions
                    let under = (0..s.track_count()).take_while(|&t| on_track(s, t).iter().all(|&i| matches!(s.layers[i].kind, LayerKind::Solid(_)))).count() as u32;
                    if under == 0 {
                        for i in 0..s.layers.len() {
                            s.layers[i].track = Some(s.track_of(i) + 1);
                        }
                        0
                    } else {
                        new_track(s, Some(under - 1))
                    }
                });
                let clips = on_track(s, track);
                let end = clips.iter().map(|&i| s.layers[i].end(s.duration)).fold(0.0, f32::max);
                let t = match at {
                    Where::Insert { t } if t < end - EPS => {
                        let t = boundary(s, &clips, t);
                        shift_after(s, track, t, it.secs, &[]);
                        t
                    }
                    _ => end,
                };
                (t, track)
            }
            Where::Track { track, t } => {
                let t = t.max(0.0);
                let track = if track < s.track_count() && !s.track_busy(track, t, t + it.secs, &[]) { track } else { new_track(s, Some(track)) };
                (t, track)
            }
            Where::Over { t, .. } => (t, new_track(s, None)),
        };
        let i = push(s, it, t, track, at);
        let end = ms(t + it.secs);
        // the next one follows this one
        at = match at {
            Where::End => Where::End,
            Where::Insert { .. } => Where::Insert { t: end },
            Where::Track { .. } => Where::Track { track, t: end },
            Where::Over { at, .. } => Where::Over { t: end, at },
        };
        // a group of overlays shares one track
        if let Where::Over { t, .. } = at {
            at = Where::Track { track, t };
        }
        out.push(i);
        settle(s);
    }
    settle(s);
    out
}

fn push(s: &mut Scene, it: &Item, t: f32, track: u32, at: Where) -> usize {
    let (cw, ch) = (s.width as f32, s.height as f32);
    let whole = (cw / it.w.max(1.0)).min(ch / it.h.max(1.0));
    let small = matches!(at, Where::Over { .. }) && it.kind == MediaKind::Image;
    let scale = if small { whole * 0.6 } else { whole };
    let pos = match at {
        Where::Over { at: Some(p), .. } if small => p,
        _ => [cw / 2.0, ch / 2.0],
    };
    let mut v = json!({
        "id": s.fresh_id(&slug(&it.name)), "path": it.path, "in": ms(t), "out": ms(t + it.secs), "track": track,
        "transform": {"position": pos, "scale": (scale as f64 * 1e4).round() / 1e4}
    });
    if it.kind == MediaKind::Video {
        v["type"] = "baked".into();
        v["fps"] = ((it.fps.min(60.0) as f64 * 1000.0).round() / 1000.0).into();
        if it.has_audio {
            v["audio"] = json!({});
        }
    } else {
        v["type"] = "image".into();
    }
    s.layers.push(serde_json::from_value(v).expect("clip layer"));
    s.layers.len() - 1
}

/// Songs run from the start to the end of the project; effects go where they're dropped.
fn place_sound(s: &mut Scene, it: &Item, at: Where) -> usize {
    let song = it.secs >= SONG_SECS;
    let t = match at {
        Where::End if song => 0.0,
        Where::End => (0..s.layers.len()).map(|i| s.layers[i].t_out.unwrap_or(0.0)).fold(0.0, f32::max).min(s.duration),
        Where::Insert { t } | Where::Track { t, .. } | Where::Over { t, .. } => t.max(0.0),
    };
    let only = !has_footage(s) && !s.layers.iter().any(|l| matches!(l.kind, LayerKind::Audio(_)));
    let track = new_track(s, None);
    let mut v = json!({"id": s.fresh_id(&slug(&it.name)), "type": "audio", "path": it.path, "bus": if song { "music" } else { "sfx" }, "in": ms(t), "track": track});
    if song {
        // no end of its own: it stops with the picture, faded
        v["fade_out"] = json!(1.0);
        if only && s.fit_length {
            s.duration = ms(t + it.secs);
        }
    } else {
        v["out"] = json!(ms(t + it.secs));
    }
    s.layers.push(serde_json::from_value(v).expect("sound layer"));
    settle(s);
    s.layers.len() - 1
}

// ------------------------------------------------------------ project length

/// Make the project as long as its clips from now on. Backdrops and captions
/// that ran to the end keep doing so.
pub fn follow_clips(s: &mut Scene) {
    let d = s.duration;
    for l in &mut s.layers {
        if backdrop(l) && l.t_out.is_some_and(|o| o >= d - EPS) {
            l.t_out = None;
        }
    }
    s.fit_length = true;
    settle(s);
}

/// With `fit_length`: the scene ends with its last clip.
pub fn settle(s: &mut Scene) {
    if !s.fit_length {
        return;
    }
    let d = s.duration;
    for l in &mut s.layers {
        if l.t_out.is_none() && !is_song(l) && (footage(l) || matches!(l.kind, LayerKind::Audio(_))) {
            l.t_out = Some(d);
        }
    }
    let end = |f: &dyn Fn(&Layer) -> bool| s.layers.iter().filter(|l| f(l)).filter_map(|l| l.t_out).reduce(f32::max);
    if let Some(e) = end(&|l| !is_song(l)).or_else(|| end(&|_| true)) {
        s.duration = ms(e.max(1.0 / s.fps.max(1.0)));
    }
}

// ------------------------------------------------------------ trimming

/// Move a layer in time with its keyframes.
pub fn shift_layer(l: &mut Layer, d: f32) {
    if d.abs() < 1e-6 {
        return;
    }
    let (a, b) = ((l.t_in + d).max(0.0), l.t_out.map(|o| o + d));
    if let Ok(mut v) = serde_json::to_value(&*l) {
        crate::parts::shift_layer_json(&mut v, d as f64);
        if let Ok(n) = serde_json::from_value::<Layer>(v) {
            *l = n;
        }
    }
    (l.t_in, l.t_out) = (ms(a), b.map(ms));
}

/// Seconds of source a clip can play, in its own (cut together) time. None: endless.
fn source_len(l: &Layer, root: &Path) -> Option<f32> {
    let f = l.file_timing()?;
    if f.looped || f.speed <= 0.0 {
        return None;
    }
    if !f.clips.is_empty() {
        return Some(f.clips.iter().map(|c| c.len()).sum::<f64>() as f32);
    }
    let p = match &l.kind {
        LayerKind::Baked(b) => &b.path,
        LayerKind::Audio(a) => &a.path,
        _ => return None,
    };
    let p = root.join(p);
    p.is_file().then(|| probe::media(&p).ok()).flatten().map(|m| m.duration as f32).filter(|d| *d > 0.0)
}

/// How far the start and the end may still be pulled out: (earlier by, later by) seconds.
fn slack(l: &Layer, dur: f32, root: &Path) -> (f32, f32) {
    let Some(f) = l.file_timing() else { return (f32::MAX, f32::MAX) };
    if f.looped || f.speed <= 0.0 {
        return (f32::MAX, f32::MAX);
    }
    let after = source_len(l, root).map_or(f32::MAX, |n| (n - f.start) / f.speed - (l.end(dur) - l.t_in));
    ((f.start / f.speed).max(0.0), after.max(0.0))
}

/// Clips from `from` on (on every track) move by d, so what's laid over the
/// video stays with it. A track that has no room to close up stays put as far
/// as it must.
fn shift_after(s: &mut Scene, track: u32, from: f32, d: f32, skip: &[usize]) {
    for t in 0..s.track_count() {
        let clips: Vec<usize> = on_track(s, t).into_iter().filter(|i| !skip.contains(i)).collect();
        let later: Vec<usize> = clips.iter().copied().filter(|&i| s.layers[i].t_in >= from - EPS && !s.layers[i].locked && !(s.layers[i].t_out.is_none() && (backdrop(&s.layers[i]) || is_song(&s.layers[i])))).collect();
        let Some(&next) = later.first() else { continue };
        let mut dd = d;
        if d < 0.0 && t != track {
            let before = clips.iter().filter(|i| !later.contains(i)).map(|&i| s.layers[i].end(s.duration)).fold(0.0, f32::max);
            dd = d.max((before - s.layers[next].t_in).min(0.0));
        }
        for i in later {
            shift_layer(&mut s.layers[i], dd);
        }
    }
    for x in &mut s.sounds {
        if x.t >= from - EPS {
            x.t = ms((x.t + d).max(0.0));
        }
    }
}

/// Does cutting this clip move the ones after it? Only on the main track:
/// overlays are placed by hand.
pub fn ripples(s: &Scene, i: usize) -> bool {
    main_track(s) == Some(s.track_of(i))
}

/// Drag the end of `who` (the first leads; the rest are linked to it) to
/// time t. Stops where the footage runs out. Returns the new end.
pub fn trim_out(s: &mut Scene, root: &Path, who: &[usize], t: f32, ripple: bool) -> f32 {
    let (dur, fd) = (s.duration, 1.0 / s.fps.max(1.0));
    let lead = who[0];
    let old = s.layers[lead].end(dur);
    let ripple = ripple && ripples(s, lead);
    let mut d = t - old;
    for &i in who {
        let l = &s.layers[i];
        d = d.min(slack(l, dur, root).1).max(fd - (l.end(dur) - l.t_in));
    }
    if !s.fit_length {
        d = d.min((dur - old).max(0.0));
    }
    for &i in who {
        let e = ms(s.layers[i].end(dur) + d);
        s.layers[i].t_out = (s.fit_length || e < dur - 1e-4).then_some(e);
    }
    if ripple {
        shift_after(s, s.track_of(lead), old, d, who);
    }
    settle(s);
    s.layers[lead].end(s.duration)
}

/// Put `who` on the markers, in the order they play: each starts on one and
/// lasts to the next. The first goes on the nearest marker at or after where it
/// starts now (a little before counts). A video too short to reach the next
/// marker ends when it runs out; clips past the last marker keep their length
/// and follow on. With `ripple`, what came after them on the main track still
/// does. Returns (clips put on a marker, clips too short).
pub fn spread(s: &mut Scene, root: &Path, who: &[usize], markers: &[f32], ripple: bool) -> (usize, usize) {
    let dur = s.duration;
    // a clip's linked partners come along; they aren't clips of their own here
    let mut lead: Vec<usize> = vec![];
    let mut order = who.to_vec();
    order.sort_by(|&a, &b| (s.layers[a].t_in, s.track_of(a), a).partial_cmp(&(s.layers[b].t_in, s.track_of(b), b)).unwrap());
    for i in order {
        // the picture leads its detached sound
        let ps = crate::link::partners(s, i);
        let sound = |j: usize| matches!(s.layers[j].kind, LayerKind::Audio(_));
        if s.layers[i].locked || ps.iter().any(|p| lead.contains(p)) || (sound(i) && ps.iter().any(|&p| who.contains(&p) && !sound(p))) {
            continue;
        }
        lead.push(i);
    }
    let Some(&first) = lead.first() else { return (0, 0) };
    let from = s.layers[first].t_in - 0.1;
    let mut marks: Vec<f32> = markers.iter().copied().filter(|m| *m >= from).collect();
    marks.sort_by(f32::total_cmp);
    if marks.is_empty() {
        return (0, 0);
    }
    let all = crate::link::with_partners(s, &lead);
    let old_end = lead.iter().map(|&i| s.layers[i].end(dur)).fold(0.0, f32::max);
    let on_main = ripples(s, first);
    let track = s.track_of(first);
    let (mut at, mut on, mut short) = (0.0, 0, 0);
    for (k, &i) in lead.iter().enumerate() {
        let (a, b) = (s.layers[i].t_in, s.layers[i].end(dur));
        let start = marks.get(k).copied().unwrap_or(at);
        on += usize::from(k < marks.len());
        let len = match marks.get(k + 1) {
            Some(next) => {
                let most = (b - a) + slack(&s.layers[i], dur, root).1;
                short += usize::from(next - start > most + 0.5 / s.fps.max(1.0));
                (next - start).min(most)
            }
            None => b - a,
        };
        for j in crate::link::with_partners(s, &[i]) {
            let e = s.layers[j].end(dur) - b;
            shift_layer(&mut s.layers[j], start - a);
            s.layers[j].t_out = Some(ms(start + len + e));
        }
        at = start + len;
    }
    if ripple && on_main {
        shift_after(s, track, old_end, at - old_end, &all);
    }
    settle(s);
    (on, short)
}

/// Drag the start of `who` to time t, skipping into the footage. With
/// `ripple` the clip stays put and gets shorter from the front. Returns
/// where the clip starts.
pub fn trim_in(s: &mut Scene, root: &Path, who: &[usize], t: f32, ripple: bool) -> f32 {
    let (dur, fd) = (s.duration, 1.0 / s.fps.max(1.0));
    let lead = who[0];
    let (old_in, old_out) = (s.layers[lead].t_in, s.layers[lead].end(dur));
    let ripple = ripple && ripples(s, lead);
    let mut d = t - old_in;
    for &i in who {
        let l = &s.layers[i];
        d = d.max(-slack(l, dur, root).0).min(l.end(dur) - l.t_in - fd);
        if !ripple {
            d = d.max(-l.t_in);
        }
    }
    for &i in who {
        let l = &mut s.layers[i];
        let end = l.end(dur);
        let new_in = ms(l.t_in + d);
        l.retime_in(new_in);
        if ripple {
            l.t_out = Some(end);
            // (shift_layer keeps times at 0 or later, so go through the end)
            let len = end - new_in;
            let home = ms(new_in - d);
            shift_layer(l, -d);
            l.t_in = home;
            l.t_out = Some(ms(home + len));
        }
    }
    if ripple {
        shift_after(s, s.track_of(lead), old_out, -d, who);
    }
    settle(s);
    s.layers[lead].t_in
}

/// Remove clips; with `ripple`, later clips close the gap a main-track clip leaves.
pub fn remove(s: &mut Scene, who: &[usize], ripple: bool) {
    let main = main_track(s);
    let mut gaps: Vec<(f32, f32)> = vec![];
    if let (true, Some(m)) = (ripple, main) {
        gaps = who.iter().filter(|&&i| s.track_of(i) == m).map(|&i| (s.layers[i].t_in, s.layers[i].end(s.duration))).collect();
    }
    let mut v = who.to_vec();
    v.sort();
    v.dedup();
    for i in v.into_iter().rev() {
        if i < s.layers.len() {
            s.layers.remove(i);
        }
    }
    gaps.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (a, b) in gaps {
        shift_after(s, main.unwrap(), b, a - b, &[]);
    }
    s.normalize_tracks();
    settle(s);
}

/// The nearest cut to t on a track: where a dropped clip slots in.
fn boundary(s: &Scene, clips: &[usize], t: f32) -> f32 {
    for &i in clips {
        let (a, b) = (s.layers[i].t_in, s.layers[i].end(s.duration));
        if t < b {
            return if t < a { t } else if t < (a + b) / 2.0 { a } else { b };
        }
    }
    t
}

/// Carry clip i (still where it was picked up) to time t on its own track:
/// it slots in between the others there and its old gap closes.
pub fn reorder(s: &mut Scene, i: usize, t: f32) {
    let track = s.track_of(i);
    let (a, b) = (s.layers[i].t_in, s.layers[i].end(s.duration));
    let len = b - a;
    let partners = crate::link::partners(s, i);
    s.layers[i].t_out = Some(b);
    let others = |s: &Scene| -> Vec<usize> { on_track(s, track).into_iter().filter(|&j| j != i).collect() };
    for j in others(s) {
        if s.layers[j].t_in >= b - EPS {
            shift_layer(&mut s.layers[j], -len);
        }
    }
    let clips = others(s);
    let end = clips.iter().map(|&j| s.layers[j].end(s.duration)).fold(0.0, f32::max);
    let to = boundary(s, &clips, t.max(0.0)).min(end);
    for j in clips {
        if s.layers[j].t_in >= to - EPS {
            shift_layer(&mut s.layers[j], len);
        }
    }
    shift_layer(&mut s.layers[i], to - a);
    for p in partners {
        shift_layer(&mut s.layers[p], to - a);
    }
    settle(s);
}

// ------------------------------------------------------------ canvas

/// How a w x h picture at `scale` sits in the canvas, so a new canvas can
/// keep it: 0 = whole picture showing, 1 = filling the canvas.
fn seat(cw: f32, ch: f32, w: f32, h: f32, scale: f32) -> Option<bool> {
    let (fit, fill) = ((cw / w).min(ch / h), (cw / w).max(ch / h));
    if (scale / fit - 1.0).abs() < 0.01 {
        Some(false)
    } else if (scale / fill - 1.0).abs() < 0.01 {
        Some(true)
    } else {
        None
    }
}

fn picture_size(l: &Layer, root: &Path) -> Option<(f32, f32)> {
    match &l.kind {
        LayerKind::Baked(b) => probe::media(&root.join(&b.path)).ok().filter(|m| m.w > 0).map(|m| (m.w as f32, m.h as f32)),
        LayerKind::Image(i) => i.crop.map(|c| (c[2], c[3])).or_else(|| probe::image_size(&root.join(&i.path)).ok().map(|(w, h)| (w as f32, h as f32))),
        _ => None,
    }
}

/// Show a whole clip (`fill` false) or fill the canvas with it, centered.
pub fn fit_layer(s: &mut Scene, root: &Path, i: usize, fill: bool) -> bool {
    let (cw, ch) = (s.width as f32, s.height as f32);
    let Some((w, h)) = picture_size(&s.layers[i], root) else { return false };
    let k = if fill { (cw / w).max(ch / h) } else { (cw / w).min(ch / h) };
    let tr = &mut s.layers[i].transform;
    tr.scale = crate::anim::Track::constant((k * 1e4).round() / 1e4);
    tr.position = crate::anim::Track::constant([cw / 2.0, ch / 2.0]);
    true
}

/// Change the canvas and keep the picture: what filled it or fit it still
/// does, the rest keeps its place and size relative to the frame.
pub fn resize_canvas(s: &mut Scene, root: &Path, w: u32, h: u32) {
    let (ow, oh) = (s.width as f32, s.height as f32);
    let (nw, nh) = (w as f32, h as f32);
    if (s.width, s.height) == (w, h) || w == 0 || h == 0 {
        return;
    }
    let k = (nw / ow).min(nh / oh);
    (s.width, s.height) = (w, h);
    for i in 0..s.layers.len() {
        let size = picture_size(&s.layers[i], root);
        let l = &mut s.layers[i];
        if l.parent.is_some() {
            continue; // moves with its parent
        }
        for key in &mut l.transform.position.keys {
            key.v = [key.v[0] * nw / ow, key.v[1] * nh / oh];
        }
        if let LayerKind::Solid(so) = &mut l.kind {
            if (so.size[0] - ow).abs() < 1.0 && (so.size[1] - oh).abs() < 1.0 {
                so.size = [nw, nh];
                continue;
            }
        }
        if backdrop(l) && !matches!(l.kind, LayerKind::Solid(_) | LayerKind::Captions(_)) {
            continue;
        }
        let seated = size.filter(|_| !l.transform.scale.is_animated()).and_then(|(pw, ph)| seat(ow, oh, pw, ph, l.transform.scale.eval(0.0)).map(|f| (pw, ph, f)));
        if let Some((pw, ph, fill)) = seated {
            let z = if fill { (nw / pw).max(nh / ph) } else { (nw / pw).min(nh / ph) };
            l.transform.scale = crate::anim::Track::constant((z * 1e4).round() / 1e4);
        } else {
            for key in &mut l.transform.scale.keys {
                key.v *= k;
            }
        }
    }
    if let Some(f) = &mut s.camera.focus {
        for key in &mut f.keys {
            key.v = [key.v[0] * nw / ow, key.v[1] * nh / oh];
        }
    }
}

/// Sizes people ask for: (name, ratio, width, height).
pub const SIZES: [(&str, &str, u32, u32); 9] = [
    ("Reel, TikTok, Short", "9:16", 1080, 1920),
    ("YouTube, vlog", "16:9", 1920, 1080),
    ("Square post", "1:1", 1080, 1080),
    ("Feed post", "4:5", 1080, 1350),
    ("Feed post, tall", "3:4", 1080, 1440),
    ("Classic TV", "4:3", 1440, 1080),
    ("Widescreen film", "21:9", 2520, 1080),
    ("4K", "16:9", 3840, 2160),
    ("4K vertical", "9:16", 2160, 3840),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn blank() -> Scene {
        serde_json::from_str(r#"{"width": 1920, "height": 1080, "fps": 30, "duration": 10, "layers": [
            {"id": "paper", "type": "solid", "color": [0,0,0,255], "size": [1920, 1080], "transform": {"position": [960, 540]}, "out": 10, "track": 0},
            {"id": "captions", "type": "captions", "words": "scene", "out": 10, "track": 1}]}"#).unwrap()
    }
    fn vid(name: &str, secs: f32) -> Item {
        Item { path: format!("/none/{name}.mp4"), name: name.into(), kind: MediaKind::Video, w: 3840.0, h: 2160.0, secs, fps: 29.97, has_audio: true, color: None }
    }
    fn photo(name: &str) -> Item {
        Item { path: format!("/none/{name}.jpg"), name: name.into(), kind: MediaKind::Image, w: 3000.0, h: 4000.0, secs: PHOTO_SECS, fps: 30.0, has_audio: false, color: None }
    }
    fn song(secs: f32) -> Item {
        Item { path: "/none/song.mp3".into(), name: "song".into(), kind: MediaKind::Audio, w: 0.0, h: 0.0, secs, fps: 30.0, has_audio: true, color: None }
    }
    fn span(s: &Scene, id: &str) -> (f32, f32) {
        let l = s.layer(id).unwrap();
        (l.t_in, l.end(s.duration))
    }
    fn at(s: &Scene, id: &str) -> usize {
        s.layers.iter().position(|l| l.id == id).unwrap()
    }
    fn root() -> &'static Path {
        Path::new("/")
    }

    #[test]
    fn dropped_clips_line_up_with_sound_and_set_the_length() {
        let mut s = blank();
        place(&mut s, &[vid("a", 42.5), photo("p"), vid("b", 7.0)], Where::End);
        assert_eq!((span(&s, "a"), span(&s, "p"), span(&s, "b")), ((0.0, 42.5), (42.5, 45.5), (45.5, 52.5)));
        assert_eq!(s.duration, 52.5);
        assert!(s.layer("a").unwrap().audio.is_some() && s.layer("p").unwrap().audio.is_none());
        assert_eq!(s.layer("a").unwrap().transform.scale.eval(0.0), 0.5);
        // above the paper, under the captions, which both still run to the end
        assert_eq!((s.track_of(0), s.track_of(at(&s, "a")), s.track_of(1)), (0, 1, 2));
        assert_eq!((span(&s, "paper").1, span(&s, "captions").1), (52.5, 52.5));
        // a song follows the picture's length instead of setting it
        place(&mut s, &[song(200.0)], Where::End);
        assert_eq!((s.duration, span(&s, "song")), (52.5, (0.0, 52.5)));
        // slotted in at the nearest cut
        place(&mut s, &[vid("c", 2.0)], Where::Insert { t: 43.0 });
        assert_eq!((span(&s, "c"), span(&s, "p"), s.duration), ((42.5, 44.5), (44.5, 47.5), 54.5));
        // nothing above a backdrop: the first clip goes underneath everything
        let mut e: Scene = serde_json::from_str(r#"{"duration": 5, "layers": [{"id": "t", "type": "text", "text": "hi"}]}"#).unwrap();
        place(&mut e, &[vid("a", 8.0)], Where::End);
        assert_eq!((e.track_of(at(&e, "a")), e.track_of(at(&e, "t")), e.duration), (0, 1, 8.0));
    }

    #[test]
    fn spreads_over_markers() {
        let mut s = blank();
        place(&mut s, &[photo("a"), photo("b"), photo("c"), photo("d")], Where::End);
        let who = [at(&s, "c"), at(&s, "a"), at(&s, "b")];
        // a marker before the first clip isn't used; d still follows c
        s.layers[who[1]].t_in = 0.5;
        assert_eq!(spread(&mut s, root(), &who, &[4.0, 0.1, 1.0, 2.5], true), (3, 0));
        assert_eq!((span(&s, "a"), span(&s, "b"), span(&s, "c")), ((1.0, 2.5), (2.5, 4.0), (4.0, 7.0)));
        assert_eq!((span(&s, "d"), s.duration), ((7.0, 10.0), 10.0));
        // more clips than markers: the rest follow on, at their own length
        let who = [at(&s, "a"), at(&s, "b"), at(&s, "c")];
        assert_eq!(spread(&mut s, root(), &who, &[1.0, 2.0], true), (2, 0));
        assert_eq!((span(&s, "a"), span(&s, "b"), span(&s, "c"), span(&s, "d").0), ((1.0, 2.0), (2.0, 3.5), (3.5, 6.5), 6.5));
        // no markers left for them: nothing moves
        assert_eq!(spread(&mut s, root(), &who, &[0.2], true), (0, 0));
        // keys travel with their clip, and markers survive a save (old files have none)
        let i = at(&s, "a");
        s.layers[i].transform.scale = serde_json::from_str(r#"[{"t": 1, "v": 0}, {"t": 1.3, "v": 1}]"#).unwrap();
        spread(&mut s, root(), &[i], &[5.0], false);
        assert_eq!(s.layers[i].transform.scale.keys[1].t, 5.3);
        s.markers = vec![1.0, 2.0];
        let j = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<Scene>(&j).unwrap().markers, [1.0, 2.0]);
        assert!(!serde_json::to_string(&blank()).unwrap().contains("markers"));
    }

    #[test]
    fn trims_ripple_on_the_main_track() {
        let mut s = blank();
        place(&mut s, &[vid("a", 10.0), vid("b", 10.0), vid("c", 10.0)], Where::End);
        place(&mut s, &[photo("over")], Where::Over { t: 21.0, at: None });
        let (a, b) = (at(&s, "a"), at(&s, "b"));
        assert_eq!(trim_out(&mut s, root(), &[a], 4.0, true), 4.0);
        assert_eq!((span(&s, "b"), span(&s, "c"), span(&s, "over"), s.duration), ((4.0, 14.0), (14.0, 24.0), (15.0, 18.0), 24.0));
        // from the front: stays put, starts later in the source, the rest closes up
        assert_eq!(trim_in(&mut s, root(), &[b], 7.0, true), 4.0);
        assert_eq!((span(&s, "b"), span(&s, "c"), s.duration), ((4.0, 11.0), (11.0, 21.0), 21.0));
        assert_eq!(s.layers[b].source_time(4.0), Some(3.0));
        // and back out, but not past the start of the footage
        trim_in(&mut s, root(), &[b], -50.0, true);
        assert_eq!((span(&s, "b"), s.layers[b].source_time(4.0)), ((4.0, 14.0), Some(0.0)));
        // without ripple the gap stays
        trim_out(&mut s, root(), &[b], 9.0, false);
        assert_eq!((span(&s, "b"), span(&s, "c")), ((4.0, 9.0), (14.0, 24.0)));
        remove(&mut s, &[a], true);
        assert_eq!((span(&s, "b"), span(&s, "c"), s.duration), ((0.0, 5.0), (10.0, 20.0), 20.0));
        // trimming an overlay never moves the video
        let o = at(&s, "over");
        let end = span(&s, "over").0 + 1.0;
        trim_out(&mut s, root(), &[o], end, true);
        assert_eq!(span(&s, "c"), (10.0, 20.0));
    }

    #[test]
    fn fixed_length_scenes_keep_their_length() {
        let mut s: Scene = serde_json::from_str(r#"{"duration": 10, "layers": [{"id": "a", "type": "baked", "path": "/none/a.mp4", "out": 6}]}"#).unwrap();
        trim_out(&mut s, root(), &[0], 14.0, false);
        assert_eq!((s.duration, s.layers[0].t_out), (10.0, None));
        settle(&mut s);
        assert_eq!(s.duration, 10.0);
        assert!(!serde_json::to_string(&s).unwrap().contains("fit_length"));
    }

    #[test]
    fn reorders_by_dragging() {
        let ids = |s: &Scene| {
            let v: Vec<String> = on_track(s, main_track(s).unwrap()).into_iter().map(|i| s.layers[i].id.clone()).collect();
            v.join("")
        };
        let mut s = blank();
        place(&mut s, &[vid("a", 3.0), vid("b", 5.0), vid("c", 4.0)], Where::End);
        let (a, c) = (at(&s, "a"), at(&s, "c"));
        reorder(&mut s, c, 0.5);
        assert_eq!((ids(&s).as_str(), span(&s, "a"), s.duration), ("cab", (4.0, 7.0), 12.0));
        reorder(&mut s, a, 11.0);
        assert_eq!((ids(&s).as_str(), span(&s, "a")), ("cba", (9.0, 12.0)));
        // no holes, no overlaps
        reorder(&mut s, c, 6.0);
        let mut t = 0.0;
        for i in on_track(&s, main_track(&s).unwrap()) {
            assert!((s.layers[i].t_in - t).abs() < 2e-3);
            t = s.layers[i].end(s.duration);
        }
        assert_eq!(s.duration, 12.0);
    }

    #[test]
    fn canvas_changes_keep_the_picture() {
        let mut s = blank();
        s.layers.push(serde_json::from_str(r#"{"id": "t", "type": "text", "text": "x", "transform": {"position": [480, 270], "scale": 2}}"#).unwrap());
        resize_canvas(&mut s, root(), 1080, 1920);
        let LayerKind::Solid(p) = &s.layers[0].kind else { panic!() };
        assert_eq!((p.size, s.layers[0].transform.position.eval(0.0)), ([1080.0, 1920.0], [540.0, 960.0]));
        assert_eq!((s.layers[2].transform.position.eval(0.0), s.layers[2].transform.scale.eval(0.0)), ([270.0, 480.0], 1.125));
        assert_eq!((canvas_for(2160.0, 3840.0), canvas_for(1080.0, 1350.0), canvas_for(853.0, 480.0)), ((1080, 1920), (1080, 1350), (854, 480)));
        assert_eq!((fps_for(29.97), fps_for(59.94), fps_for(23.976), fps_for(240.0), fps_for(12.0)), (30.0, 60.0, 24.0, 30.0, 24.0));
    }
}
