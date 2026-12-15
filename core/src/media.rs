//! Time-based layers: video (`baked`) playback speed, take cutting with a clip
//! list, picture holds, nested scenes (`comp`), and what shows past a layer's
//! edges. The time mapping here is public so the audio mix can follow the
//! same cuts as the picture.

use crate::anim::Track;
use crate::scene::{Layer, LayerKind};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// What a layer shows outside its own rectangle when a zoom or drop exposes
/// the canvas behind it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
    /// Nothing (the layer ends at its rectangle).
    #[default]
    Transparent,
    /// Smear the border pixels outward.
    Clamp,
    /// Mirror the picture beyond its border (cv2 BORDER_REFLECT).
    Reflect,
}
impl Edge {
    pub fn is_transparent(&self) -> bool {
        *self == Edge::Transparent
    }
}

/// One piece of a source, in source seconds: `[s, e]`, or `[s, e, lo, hi]`
/// when the picture should hold inside [lo, hi] (the voice keeps playing).
/// Start and end are f64: a take cut into dozens of pieces adds their
/// lengths up, and f32 would drift the voice by samples a minute in.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "Vec<f64>", into = "Vec<f64>")]
pub struct Clip {
    pub s: f64,
    pub e: f64,
    pub hold: Option<[f32; 2]>,
}
impl TryFrom<Vec<f64>> for Clip {
    type Error = String;
    fn try_from(v: Vec<f64>) -> Result<Clip, String> {
        match v.as_slice() {
            [s, e] => Ok(Clip { s: *s, e: *e, hold: None }),
            [s, e, lo, hi] => Ok(Clip { s: *s, e: *e, hold: Some([*lo as f32, *hi as f32]) }),
            _ => Err(format!("a clip is [start, end] or [start, end, hold_lo, hold_hi] in source seconds, got {v:?}")),
        }
    }
}
impl From<Clip> for Vec<f64> {
    fn from(c: Clip) -> Vec<f64> {
        match c.hold {
            // the hold went through f32: write it back as that f32's shortest decimal
            Some([lo, hi]) => vec![c.s, c.e, f32_to_f64(lo), f32_to_f64(hi)],
            None => vec![c.s, c.e],
        }
    }
}
fn f32_to_f64(v: f32) -> f64 {
    v.to_string().parse().unwrap_or(v as f64)
}
impl Clip {
    pub fn len(&self) -> f64 {
        (self.e - self.s).max(0.0)
    }
}

/// Another scene drawn as a layer. It renders with its own camera, grain,
/// vignette and background, then gets this layer's transform and look.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CompSpec {
    /// The scene JSON (relative to the repo root, or absolute).
    pub path: String,
    /// Seconds into the sub-scene at the layer's `in` time.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub start: f32,
    /// Playback rate (keyframe it to remap time; sub-time is the integral).
    #[serde(default = "one_track", skip_serializing_if = "is_one_track")]
    pub speed: Track<f32>,
    #[serde(default, skip_serializing_if = "is_false", rename = "loop")]
    pub looped: bool,
    #[serde(default, skip_serializing_if = "Edge::is_transparent")]
    pub edge: Edge,
    /// Round the picture's corners (px).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub radius: f32,
    /// Values for the component's `params` (numbers and colors may be keys or expressions).
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub params: serde_json::Map<String, serde_json::Value>,
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}
fn is_false(b: &bool) -> bool {
    !*b
}
fn one_track() -> Track<f32> {
    Track::constant(1.0)
}
fn is_one_track(t: &Track<f32>) -> bool {
    t.is_const(&1.0)
}

/// ∫ track dt from a to b (scene seconds). Constant tracks are exact; keyed
/// ones use the midpoint rule per key segment (never sampling a hold's jump).
pub fn integrate(tr: &Track<f32>, a: f32, b: f32) -> f32 {
    if b < a {
        return -integrate(tr, b, a);
    }
    if b == a {
        return 0.0;
    }
    if !tr.is_animated() {
        return tr.keys[0].v * (b - a);
    }
    let mut cuts: Vec<f32> = vec![a];
    cuts.extend(tr.keys.iter().map(|k| k.t).filter(|&k| k > a && k < b));
    cuts.push(b);
    let mut sum = 0.0;
    for w in cuts.windows(2) {
        let (x0, x1) = (w[0], w[1]);
        let n = 24;
        let h = (x1 - x0) / n as f32;
        for i in 0..n {
            sum += tr.eval(x0 + (i as f32 + 0.5) * h) * h;
        }
    }
    sum
}

/// A stretch of scene time over which a layer's source advances linearly:
/// at scene time `t` in [t0, t1) the source is at `src + (t - t0) * rate`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SourceSpan {
    pub t0: f64,
    pub t1: f64,
    pub src: f64,
    pub rate: f64,
}

/// How a layer that plays a file (video or audio) maps its own time to the
/// file: `start + speed·(t − in)` into the clip list (or the file).
#[derive(Clone, Copy, Debug)]
pub struct FileTiming<'a> {
    pub start: f32,
    pub speed: f32,
    pub clips: &'a [Clip],
    pub looped: bool,
}

impl Layer {
    /// Start, speed, clips and loop of a video (`baked`) or `audio` layer.
    pub fn file_timing(&self) -> Option<FileTiming<'_>> {
        match &self.kind {
            LayerKind::Baked(b) => Some(FileTiming { start: b.start, speed: b.speed, clips: &b.clips, looped: b.looped }),
            LayerKind::Audio(a) => Some(FileTiming { start: a.start, speed: a.speed, clips: &a.clips, looped: a.looped }),
            _ => None,
        }
    }

    /// Seconds into the layer's own timeline (the clip list laid end to end,
    /// or the sub-scene) at scene time t: `start + speed·(t − in)`. None for
    /// layers that don't play media.
    pub fn local_time(&self, t: f32) -> Option<f32> {
        match &self.kind {
            LayerKind::Baked(_) | LayerKind::Audio(_) => self.file_timing().map(|f| f.start + (t - self.t_in) * f.speed),
            LayerKind::Comp(c) => Some(c.start + integrate(&c.speed, self.t_in, t)),
            _ => None,
        }
    }

    /// Where the source plays at scene time t, through the clip list: what the
    /// audio of this layer should be at t. None outside the layer's in/out,
    /// before the source starts, or past the end of the clip list (unless
    /// looped). Picture holds are ignored (the voice keeps playing). Without
    /// clips, a looped layer wraps at the source's length, which only the
    /// caller knows, so the time is returned unwrapped.
    pub fn source_time(&self, t: f32) -> Option<f32> {
        if t < self.t_in || self.t_out.map_or(false, |o| t >= o) {
            return None;
        }
        let local = self.local_time(t)?;
        match self.file_timing() {
            Some(f) if !f.clips.is_empty() => clip_at(f.clips, local as f64, f.looped).map(|(src, _)| src as f32),
            _ => (local >= 0.0).then_some(local),
        }
    }

    /// The source moment the picture shows at scene time t (seconds): like
    /// `source_time`, but held on the first/last frame past the ends and
    /// clamped by `hold` (per clip and per layer). `fps` is the source frame
    /// rate, so the end holds on the clip's last whole frame.
    pub fn picture_time(&self, t: f32, fps: f32) -> f32 {
        let Some(local) = self.local_time(t) else { return 0.0 };
        let LayerKind::Baked(b) = &self.kind else { return local.max(0.0) };
        let half = 0.5 / fps.max(1.0) as f64;
        let mut src = if b.clips.is_empty() {
            local.max(0.0)
        } else {
            let total: f64 = b.clips.iter().map(Clip::len).sum();
            let local = local as f64;
            let local = if b.looped && total > 0.0 { local.rem_euclid(total) } else { local };
            match clip_at(&b.clips, local, false) {
                Some((src, k)) => hold(src as f32, b.clips[k].hold),
                None if local < 0.0 => hold(b.clips[0].s as f32, b.clips[0].hold),
                None => {
                    let c = b.clips.last().unwrap();
                    hold((c.e - half).max(c.s) as f32, c.hold)
                }
            }
        };
        if let Some(h) = b.hold {
            src = hold(src, Some(h));
        }
        src
    }

    /// Move the layer's `in` to `t_in` keeping its media where it was in
    /// time (trimming the head of a video skips into it, like a real editor).
    pub fn retime_in(&mut self, t_in: f32) {
        let local = self.local_time(t_in);
        match (&mut self.kind, local) {
            (LayerKind::Baked(b), Some(l)) => b.start = l.max(0.0),
            (LayerKind::Comp(c), Some(l)) => c.start = l.max(0.0),
            (LayerKind::Audio(a), Some(l)) => a.start = l.max(0.0),
            _ => {}
        }
        self.t_in = t_in;
    }

    /// Scene time [t0, t1) cut into spans where the source advances linearly
    /// (one per clip piece crossed), for mixing a layer's audio in step with
    /// its picture. Empty outside in/out or past the end of the clip list.
    pub fn source_spans(&self, t0: f32, t1: f32) -> Vec<SourceSpan> {
        let a = t0.max(self.t_in) as f64;
        let b = self.t_out.map_or(t1, |o| t1.min(o)) as f64;
        let mut out = vec![];
        if b <= a {
            return out;
        }
        match &self.kind {
            LayerKind::Baked(_) | LayerKind::Audio(_) => {
                let bk = self.file_timing().unwrap();
                // in f64 throughout: the sample a clip lands on
                let rate = bk.speed as f64;
                let local_at = |t: f64| bk.start as f64 + (t - self.t_in as f64) * rate;
                if bk.clips.is_empty() || rate <= 0.0 {
                    let src = local_at(a);
                    if rate <= 0.0 || src >= 0.0 {
                        out.push(SourceSpan { t0: a, t1: b, src, rate });
                    }
                    return out;
                }
                let mut cur = a;
                for _ in 0..10_000 {
                    if cur >= b - 1e-6 {
                        break;
                    }
                    let local = local_at(cur);
                    let total: f64 = bk.clips.iter().map(Clip::len).sum();
                    let local = if bk.looped && total > 0.0 { local.rem_euclid(total) } else { local };
                    let Some((src, k)) = clip_at(bk.clips, local, false) else {
                        if local < 0.0 {
                            // before the first piece: skip ahead to where it starts
                            cur += -local / rate;
                            continue;
                        }
                        break;
                    };
                    let left = (bk.clips[k].e - src).max(0.0) / rate;
                    let end = b.min(cur + left.max(1e-5));
                    out.push(SourceSpan { t0: cur, t1: end, src, rate });
                    cur = end;
                }
            }
            LayerKind::Comp(c) => {
                let (a, b) = (a as f32, b as f32);
                if !c.speed.is_animated() {
                    out.push(SourceSpan { t0: a as f64, t1: b as f64, src: self.local_time(a).unwrap() as f64, rate: c.speed.keys[0].v as f64 });
                } else {
                    // a time remap: short linear pieces
                    let step = 1.0 / 60.0;
                    let mut cur = a;
                    while cur < b - 1e-6 {
                        let end = b.min(cur + step);
                        let (s0, s1) = (self.local_time(cur).unwrap(), self.local_time(end).unwrap());
                        out.push(SourceSpan { t0: cur as f64, t1: end as f64, src: s0 as f64, rate: ((s1 - s0) / (end - cur)) as f64 });
                        cur = end;
                    }
                }
            }
            _ => {}
        }
        out
    }
}

/// Where each source time sits in a file's decoded audio when its timestamps
/// jump. A concatenated take can carry AAC packets that last 1 or 703 samples
/// by their timestamps but still decode to 1024 (takes/iblis/selects.mp4 has
/// 26, 396 ms in all): a plain decode then runs ahead of the timestamps, while
/// ffmpeg's `-ss` and `atrim` find a time by timestamp. `index` maps the way
/// atrim does: the first decoded frame (in decode order) whose timestamps
/// reach past the time, and the offset into it; from there the samples play
/// on in decode order.
#[derive(Clone, Debug, PartialEq)]
pub struct PtsMap {
    /// Per decoded frame, in output samples: (timestamp from the first frame, first sample in the decode, length).
    frames: Vec<(f64, f64, f64)>,
}
impl PtsMap {
    /// From each decoded frame's (pts in seconds, samples at `rate`). None when
    /// the timestamps run on without a jump (sample count and time agree).
    pub fn from_frames(frames: &[(f64, u32)], rate: f64, out_rate: f64) -> Option<PtsMap> {
        let first = frames.first()?.0;
        let mut out = Vec::with_capacity(frames.len());
        let (mut at, mut jumps) = (0.0, false);
        for (k, &(pts, nb)) in frames.iter().enumerate() {
            let p = (pts - first) * out_rate;
            let len = nb as f64 * out_rate / rate;
            if k > 0 && (p - at).abs() > 0.5 {
                jumps = true;
            }
            out.push((p, at, len));
            at += len;
        }
        jumps.then_some(PtsMap { frames: out })
    }

    /// Decoded-sample position (output rate) of source time `t` seconds.
    pub fn index(&self, t: f64, out_rate: f64) -> f64 {
        let target = t * out_rate;
        // frames keep a rising start, so their ends rise too: the first that reaches past target
        let k = self.frames.partition_point(|f| f.0 + f.2 <= target);
        match self.frames.get(k) {
            Some(&(p, start, _)) => start + (target - p).max(0.0),
            None => {
                let &(p, start, len) = self.frames.last().unwrap();
                start + len + (target - p - len)
            }
        }
    }

    /// Total drift at the end: decoded samples past what the timestamps cover.
    pub fn drift(&self) -> f64 {
        let &(p, start, _) = self.frames.last().unwrap();
        start - p
    }

    /// Probe `path` with ffprobe: packets first (cheap); only when their
    /// durations vary or their timestamps jump, the decoded frames.
    pub fn probe(path: &std::path::Path, out_rate: f64) -> anyhow::Result<Option<PtsMap>> {
        use anyhow::Context;
        let run = |entries: &str| -> anyhow::Result<String> {
            let out = std::process::Command::new("ffprobe")
                .args(["-v", "error", "-select_streams", "a:0", "-show_entries", entries, "-of", "compact=p=0"])
                .arg(path)
                .output()
                .context("running ffprobe")?;
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        };
        let fields = |line: &str| -> HashMap<String, String> { line.split('|').filter_map(|kv| kv.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect() };
        let (mut tb, mut rate) = (None, None);
        let mut pk: Vec<(i64, i64)> = vec![];
        for line in run("stream=time_base,sample_rate:packet=pts,duration")?.lines() {
            let f = fields(line);
            if let Some(t) = f.get("time_base") {
                tb = t.split_once('/').and_then(|(a, b)| Some(a.parse::<f64>().ok()? / b.parse::<f64>().ok()?));
                rate = f.get("sample_rate").and_then(|r| r.parse::<f64>().ok());
            } else if let (Some(Ok(p)), Some(Ok(d))) = (f.get("pts").map(|v| v.parse::<i64>()), f.get("duration").map(|v| v.parse::<i64>())) {
                pk.push((p, d));
            }
        }
        let (Some(tb), Some(rate)) = (tb, rate) else { return Ok(None) };
        let steady = pk.len() < 2 || pk.windows(2).enumerate().all(|(k, w)| w[1].0 == w[0].0 + w[0].1 && (k + 2 == pk.len() || w[0].1 == pk[0].1));
        if steady {
            return Ok(None);
        }
        let mut frames = vec![];
        for line in run("frame=pts,nb_samples")?.lines() {
            let f = fields(line);
            if let (Some(Ok(p)), Some(Ok(n))) = (f.get("pts").map(|v| v.parse::<i64>()), f.get("nb_samples").map(|v| v.parse::<u32>())) {
                frames.push((p as f64 * tb, n));
            }
        }
        Ok(PtsMap::from_frames(&frames, rate, out_rate))
    }
}

fn hold(src: f32, h: Option<[f32; 2]>) -> f32 {
    match h {
        Some([lo, hi]) if hi >= lo => src.clamp(lo, hi),
        _ => src,
    }
}

/// Clip-list time -> (source time, clip index). None before 0 or past the end
/// (unless looped).
pub fn clip_at(clips: &[Clip], local: f64, looped: bool) -> Option<(f64, usize)> {
    let total: f64 = clips.iter().map(Clip::len).sum();
    let local = if looped && total > 0.0 { local.rem_euclid(total) } else { local };
    if local < 0.0 {
        return None;
    }
    let mut acc = 0.0;
    for (k, c) in clips.iter().enumerate() {
        if local < acc + c.len() {
            return Some((c.s + (local - acc), k));
        }
        acc += c.len();
    }
    None
}

/// Layer-time of each cut between clips (for drawing them on the timeline).
pub fn cut_times(layer: &Layer) -> Vec<f32> {
    let Some(b) = layer.file_timing() else { return vec![] };
    if b.clips.len() < 2 || b.speed <= 0.0 {
        return vec![];
    }
    let mut acc = 0.0;
    let mut out = vec![];
    for c in &b.clips[..b.clips.len() - 1] {
        acc += c.len();
        out.push(layer.t_in + ((acc - b.start as f64) / b.speed as f64) as f32);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::Layer;

    fn video(json: &str) -> Layer {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn clips_map_layer_time_to_source() {
        let l = video(r#"{"id":"face","type":"baked","path":"x.mp4","in":2,"clips":[[10,11],[20,22,20.2,21.5]]}"#);
        assert_eq!(l.source_time(1.0), None);
        assert!((l.source_time(2.5).unwrap() - 10.5).abs() < 1e-5);
        assert!((l.source_time(3.25).unwrap() - 20.25).abs() < 1e-5);
        assert_eq!(l.source_time(5.5), None); // past the clips
        // the picture holds inside the clip's [lo, hi] and on the last frame past the end
        assert!((l.picture_time(3.1, 30.0) - 20.2).abs() < 1e-5);
        assert!((l.picture_time(9.0, 30.0) - 21.5).abs() < 1e-5);
        let spans = l.source_spans(0.0, 10.0);
        assert_eq!(spans.len(), 2);
        assert!((spans[0].t0 - 2.0).abs() < 1e-5 && (spans[0].t1 - 3.0).abs() < 1e-5 && spans[0].src == 10.0);
        assert!((spans[1].t1 - 5.0).abs() < 1e-4 && spans[1].src == 20.0);
        assert_eq!(cut_times(&l), vec![3.0]);
        // round trip keeps the compact array form
        let s = serde_json::to_string(&l.kind).unwrap();
        assert!(s.contains("[10.0,11.0]") && s.contains("[20.0,22.0,20.2,21.5]"), "{s}");
    }

    #[test]
    fn pts_map_finds_times_like_atrim() {
        // 1024-sample frames, the third stamped 1 sample after the second's start (it overlaps by 1023)
        let fr = [(0.0, 1024), (1024.0 / 48000.0, 1024), (1025.0 / 48000.0, 1024), (2049.0 / 48000.0, 1024)];
        let m = PtsMap::from_frames(&fr, 48000.0, 48000.0).unwrap();
        assert_eq!(m.index(0.01, 48000.0), 480.0);
        // 1500 by timestamp: the second frame (1024..2048 decoded) already reaches it
        assert_eq!(m.index(1500.0 / 48000.0, 48000.0), 1500.0);
        // 2100 by timestamp: the third frame (stamped 1025..2049) ends before it, so the fourth (decoded from 3072, stamped 2049)
        assert_eq!(m.index(2100.0 / 48000.0, 48000.0), 3072.0 + 51.0);
        assert_eq!(m.drift(), 1023.0);
        assert!(PtsMap::from_frames(&[(0.0, 1024), (1024.0 / 48000.0, 1024)], 48000.0, 48000.0).is_none());
    }

    #[test]
    fn speed_and_time_remap() {
        let l = video(r#"{"id":"v","type":"baked","path":"x.mp4","in":1,"start":0.5,"speed":2}"#);
        assert!((l.source_time(2.0).unwrap() - 2.5).abs() < 1e-5);
        let c = video(r#"{"id":"c","type":"comp","path":"s.json","speed":[{"t":0,"v":1},{"t":2,"v":3}]}"#);
        // ∫ (1 + t) dt from 0 to 2 = 4
        assert!((c.local_time(2.0).unwrap() - 4.0).abs() < 1e-3);
        let plain = video(r#"{"id":"c","type":"comp","path":"s.json"}"#);
        assert_eq!(serde_json::to_value(&plain.kind).unwrap(), serde_json::json!({"type":"comp","path":"s.json"}));
    }
}
