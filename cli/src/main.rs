//! cutout: headless stills and videos from scene JSON. No GPU, no display.
//!
//!   cutout still  <scene.json> <t> <out.png> [--scale 0.5]
//!   cutout render <scene.json> <out.mp4> [--fast] [--scale s] [--from t] [--to t] [--no-audio]
//!   cutout check  <scene.json>
//!   cutout mix    <scene.json> <out.wav>
//!   cutout insert-part <scene.json> <part.json or name> [key=value…] --at t [-o out.json]
//!   cutout effect <scene.json> <layer-id> <effect> --at t [-o out.json]
//!   cutout detach-audio <scene.json> <layer-id> [-o out.json]
//!   cutout library <scene.json>
//!   cutout preview <scene-or-component.json> [--params k=v …] [--times a,b,c | --frames N] [-o sheet.png]
//!   cutout new component <name>
//!   cutout cover <project-dir|cover.json> [-o out.png] [--scale s]
//!   cutout projects [editing-root] [--thumbs]

use anyhow::{anyhow, bail, Context, Result};
use cutout_core::{plan, scene, Assets, Backend, LayerKind, Scene};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

const USAGE: &str = "usage:
  cutout still  <scene.json> <t> <out.png> [--scale 0.5] [--gpu]
  cutout render <scene.json> <out.mp4|.mov|.gif> [--fast] [--scale s | --width px] [--fps n] [--from t] [--to t] [--no-audio] [--cpu] [--hw]
  cutout add    <scene.json> <file>… [--at t] put videos, photos and songs on the timeline, one after another
                                             (at the nearest cut to t, or at the end). Makes the scene,
                                             shaped like the first video, if it isn't there yet
  cutout ingest <src> <project> [--dry]      copy photos, videos and sounds into the project's assets/,
                                             named by when they were taken (2026-07-17_1530_name.jpg,
                                             US Eastern time); skips exact duplicates, and only adds
                                             what's new when run again. --dry only says what it would do
  cutout check  <scene.json>
  cutout mix    <scene.json> <out.wav>       the scene's soundtrack (sounds, music, voice, limiter) as 48 kHz float WAV
  cutout bench  <scene.json> [--scale s]     time rendering every frame (no encoding)
  cutout insert-part <scene.json> <part.json or name> [key=value…] --at t [-o out.json]
                                             insert a part (as the editor's Insert panel does); writes
                                             the scene back, or to -o
  cutout effect <scene.json> <layer-id> <effect> --at t [-o out.json]
                                             apply an effect preset (flash_red, pop_in, flip_in…)
  cutout detach-audio <scene.json> <layer-id> [-o out.json]
                                             split a video clip's sound into a linked audio layer
                                             (same source and cuts; the video's audio is muted)
  cutout library <scene.json>                list the shelves and parts the editor's Insert panel shows
  cutout preview <scene-or-component.json> [--params k=v …] [--times a,b,c | --frames N] [--width px] [-o sheet.png]
                                             a contact sheet: frames in a grid, each stamped with its time
                                             (small; for looking at motion in one image). Params: numbers,
                                             JSON (colors [r,g,b,a] or keys) or text
  cutout new component <name> [--dir d]      start a component file (default: the project's
                                             scripts/cutout/components/, else ./components/)
  cutout cover <project-dir|cover.json> [-o out.png] [--scale s]
                                             render a project's cover (its one-frame cover.json) to PNG;
                                             default renders/cutout/<name>_cover.png
  cutout projects [editing-root] [--thumbs]  list workspaces and projects (default ~/Documents/Editing);
                                             --thumbs renders the project browser's cover thumbnails
                                             (cached in <root>/renders/cache/covers/)

  --fast      half size at half frame rate with ultrafast x264 (like FAST=1 in the kit)
  --cpu       draw on the CPU (default: the GPU when there is an adapter; CUTOUT_BACKEND=cpu too)
  --hw        encode with the Mac's hardware H.264 encoder (videotoolbox) instead of x264
  --no-audio  skip the scene's audio (otherwise muxed in: AAC 192k in .mp4, PCM in .mov,
              0.6 s fade-out at the end, 0.05 s fade-in when --from > 0). Scenes with
              sounds/music/vo/master/bed or layer audio get the full mix instead (AAC 256k
              or master.bitrate, no extra fades)
  CUTOUT_VERBOSE=1 prints the ffmpeg command line; CUTOUT_PROFILE=1 prints ms/frame per stage.
  REEL_PRESET overrides the x264 preset (default veryfast).";

fn main() {
    if let Err(e) = run() {
        eprintln!("cutout: {e:#}");
        std::process::exit(1);
    }
}

struct Args {
    pos: Vec<String>,
    flags: Vec<(String, Option<String>)>,
}
impl Args {
    fn parse() -> Args {
        let mut pos = vec![];
        let mut flags = vec![];
        let mut it = std::env::args().skip(1).peekable();
        while let Some(a) = it.next() {
            if let Some(name) = a.strip_prefix("--") {
                let takes_val = matches!(name, "scale" | "from" | "to" | "fps" | "at" | "out" | "params" | "times" | "frames" | "width" | "dir");
                flags.push((name.to_string(), if takes_val { it.next() } else { None }));
            } else {
                pos.push(a);
            }
        }
        Args { pos, flags }
    }
    fn all(&self, f: &str) -> Vec<String> {
        self.flags.iter().filter(|(n, _)| n == f).filter_map(|(_, v)| v.clone()).collect()
    }
    fn has(&self, f: &str) -> bool {
        self.flags.iter().any(|(n, _)| n == f)
    }
    fn num(&self, f: &str) -> Result<Option<f32>> {
        match self.flags.iter().find(|(n, _)| n == f) {
            Some((_, Some(v))) => Ok(Some(v.parse().with_context(|| format!("--{f} {v}"))?)),
            Some((_, None)) => bail!("--{f} needs a value"),
            None => Ok(None),
        }
    }
}

fn open(path: &str) -> Result<(Scene, Assets)> {
    let p = PathBuf::from(path);
    let scene = Scene::load(&p)?;
    let mut assets = Assets::new(scene::find_root(&p));
    assets.small = scene.fit_length;
    Ok((scene, assets))
}

fn run() -> Result<()> {
    let a = Args::parse();
    match a.pos.first().map(|s| s.as_str()) {
        Some("still") if a.pos.len() == 4 => still(&a),
        Some("render") if a.pos.len() == 3 => render(&a),
        Some("add") if a.pos.len() >= 3 => add(&a),
        Some("ingest") if a.pos.len() == 3 => ingest(&a),
        Some("check") if a.pos.len() == 2 => check(&a),
        Some("bench") if a.pos.len() == 2 => bench(&a),
        Some("mix") if a.pos.len() == 3 => mix_cmd(&a),
        Some("insert-part") if a.pos.len() >= 3 => insert_part(&a),
        Some("effect") if a.pos.len() >= 4 => effect(&a),
        Some("library") if a.pos.len() == 2 => library(&a),
        Some("detach-audio") if a.pos.len() >= 3 => detach_audio(&a),
        Some("preview") if a.pos.len() >= 2 => preview(&a),
        Some("new") if a.pos.len() == 3 && a.pos[1] == "component" => new_component(&a),
        Some("cover") if a.pos.len() >= 2 => cover(&a),
        Some("projects") if a.pos.len() <= 2 => projects(&a),
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2)
        }
    }
}

/// Put files on a scene's timeline, like dropping them on the editor.
fn add(a: &Args) -> Result<()> {
    use cutout_core::cut;
    let p = PathBuf::from(&a.pos[1]);
    let new = !p.is_file();
    let dir = p.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let root = if new { scene::find_root(dir) } else { scene::find_root(&p) };
    let files: Vec<PathBuf> = a.pos[2..].iter().map(|f| std::fs::canonicalize(f).with_context(|| f.clone())).collect::<Result<_>>()?;
    let items: Vec<cut::Item> = {
        use rayon::prelude::*;
        files.par_iter().map(|f| cut::prepare(&root, f).with_context(|| f.display().to_string())).collect::<Result<_>>()?
    };
    let mut s = if new { cutout_core::project::blank_timeline(1920, 1080, 30.0) } else { Scene::load(&p)? };
    if new {
        cut::match_first(&mut s, &root, &items);
    }
    let at = a.num("at")?.map_or(cut::Where::End, |t| cut::Where::Insert { t });
    for i in cut::place(&mut s, &items, at) {
        let l = &s.layers[i];
        eprintln!("{}: {:.2} to {:.2} s{}", l.id, l.t_in, l.end(s.duration), if l.audio.is_some() { ", with sound" } else { "" });
    }
    s.save(&p)?;
    eprintln!("{}: {}x{} @ {} fps, {:.2} s", p.display(), s.width, s.height, s.fps, s.duration);
    Ok(())
}

/// Media into a project's assets/, named by date.
fn ingest(a: &Args) -> Result<()> {
    use cutout_core::ingest::{ingest, From};
    let p = PathBuf::from(&a.pos[2]);
    if !p.exists() {
        bail!("{} isn't there: make the project first (in the editor, or `cutout add`)", p.display());
    }
    let p = std::fs::canonicalize(&p)?;
    let dir = if p.is_dir() { p.as_path() } else { p.parent().unwrap() };
    let dry = a.has("dry");
    // find_root falls back to the current folder: files must never land there by accident
    let found = scene::find_root(&p);
    let root = if dir.starts_with(&found) && found.join("assets").is_dir() {
        found
    } else if dir.join(cutout_core::project::MANIFEST).is_file() || dir.join(cutout_core::library::FILE_NAME).is_file() {
        dir.to_path_buf()
    } else {
        bail!("{} isn't a Cutout project (no project.json or library.json)", dir.display());
    };
    let r = ingest(Path::new(&a.pos[1]), &root, dry, |i, n| {
        if i % 25 == 0 || i == n {
            eprint!("\r  {}%", i * 100 / n.max(1));
        }
    })?;
    eprintln!();
    for (_, rel, _) in &r.added {
        println!("{rel}");
    }
    for (f, same) in &r.same {
        println!("duplicate: {} (same as {same})", f.display());
    }
    for (f, why) in &r.skipped {
        println!("skipped: {}: {why}", f.display());
    }
    let guess: Vec<_> = r.added.iter().filter(|a| a.2 == From::Modified).collect();
    if !guess.is_empty() {
        println!("no date in the file or its name, so these went by the modified time (it may be when it was downloaded):");
        for (f, rel, _) in &guess {
            println!("  {} -> {rel}", f.display());
        }
    }
    println!("{} {} of {} files into {}/assets", if dry { "would copy" } else { "copied" }, r.added.len(), r.added.len() + r.same.len() + r.skipped.len(), root.display());
    for w in [From::Exif, From::Video, From::Name, From::Modified] {
        println!("  {:>5} dated by {}", r.added.iter().filter(|a| a.2 == w).count(), w.label());
    }
    println!("  {:>5} duplicates, {} skipped", r.same.len(), r.skipped.len());
    Ok(())
}

fn still(a: &Args) -> Result<()> {
    let (scene, mut assets) = open(&a.pos[1])?;
    let t: f32 = a.pos[2].parse().context("time")?;
    let res = a.num("scale")?.unwrap_or(1.0);
    let t0 = Instant::now();
    let (img, errs) = if a.has("gpu") {
        let mut errs = vec![];
        let p = plan::build(&scene, &mut assets, t, res, &mut errs);
        (cutout_core::gpu::Gpu::headless()?.render(&p)?, errs)
    } else {
        cutout_core::render_still(&scene, &mut assets, t, res)
    };
    for e in &errs {
        eprintln!("warning: {e}");
    }
    img.save(&a.pos[3]).with_context(|| format!("writing {}", a.pos[3]))?;
    eprintln!("wrote {} ({}x{}, t={t}) in {:.0} ms", a.pos[3], img.width(), img.height(), t0.elapsed().as_secs_f64() * 1000.0);
    Ok(())
}

fn render(a: &Args) -> Result<()> {
    let (scene, mut assets) = open(&a.pos[1])?;
    let out = &a.pos[2];
    let fast = a.has("fast");
    let gif = out.to_lowercase().ends_with(".gif");
    let res = match a.num("width")? {
        Some(w) => w / scene.width.max(1) as f32,
        None => a.num("scale")?.unwrap_or(if fast { 0.5 } else if gif { (640.0 / scene.width.max(scene.height) as f32).min(1.0) } else { 1.0 }),
    };
    let fps = a.num("fps")?.unwrap_or(if fast { scene.fps / 2.0 } else if gif { scene.fps.min(15.0) } else { scene.fps });
    let from = a.num("from")?.unwrap_or(0.0);
    let to = a.num("to")?.unwrap_or(scene.duration).min(scene.duration);
    let n = ((to - from) * fps).round().max(1.0) as usize;
    let preset = std::env::var("REEL_PRESET").unwrap_or_else(|_| if fast { "ultrafast".into() } else { "veryfast".into() });

    // first frame tells us the output size
    let mut errs = vec![];
    let first = plan::build(&scene, &mut assets, from, res, &mut errs);
    let (w, h) = (first.width & !1, first.height & !1);
    let alpha = out.to_lowercase().ends_with(".mov");
    let mut cmd = std::process::Command::new("ffmpeg");
    cmd.args(["-y", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", if alpha { "rgba" } else { "rgb24" }]);
    cmd.args(["-s", &format!("{w}x{h}"), "-r", &fps.to_string(), "-i", "-"]);
    let dur = n as f32 / fps; // exact length of the video we're about to write
    let silent = gif || a.has("no-audio");
    // a GIF's palette needs every frame first: they wait in a lossless file
    let gif_tmp = gif.then(|| TempFile(std::env::temp_dir().join(format!("cutout_gif_{}.mkv", std::process::id()))));
    let mixed = !silent && cutout_core::mix::uses_mix(&scene);
    let mut _mix_tmp = None;
    let audio = if silent {
        None
    } else if mixed {
        let (input, filter, tmp) = mix_input(&scene, &assets, from, dur)?;
        _mix_tmp = tmp;
        Some((input, filter))
    } else {
        audio_input(&scene, &assets, from, dur)
    };
    if let Some((input, filter)) = &audio {
        cmd.args(input);
        cmd.args(["-filter_complex", filter, "-map", "0:v", "-map", "[a]"]);
    }
    // RGB to BT.709, and say so in the file
    if !gif {
        cmd.args(["-vf", cutout_core::probe::EXPORT_VF]).args(cutout_core::probe::EXPORT_TAGS);
    }
    if gif {
        cmd.args(["-c:v", "libx264rgb", "-preset", "ultrafast", "-qp", "0"]);
    } else if alpha {
        cmd.args(["-c:v", "prores_ks", "-profile:v", "4444", "-pix_fmt", "yuva444p10le"]);
    } else if a.has("hw") {
        // the Mac's hardware encoder: much less CPU, a little less quality per bit
        cmd.args(["-c:v", "h264_videotoolbox", "-q:v", "70", "-pix_fmt", "yuv420p", "-movflags", "+faststart"]);
    } else {
        cmd.args(["-c:v", "libx264", "-preset", &preset, "-crf", "18", "-pix_fmt", "yuv420p", "-movflags", "+faststart"]);
    }
    if audio.is_some() {
        // .mov is an intermediate for further editing, so keep it lossless
        if alpha {
            cmd.args(["-c:a", "pcm_s16le"]);
        } else {
            let br = if mixed { scene.master.as_ref().map_or("256k".to_string(), |m| m.bitrate.clone()) } else { "192k".into() };
            cmd.args(["-c:a", "aac", "-b:a", &br]);
        }
        cmd.args(["-t", &format!("{dur:.4}")]);
    }
    match &gif_tmp {
        Some(t) => cmd.arg(&t.0),
        None => cmd.arg(out),
    };
    cmd.stdin(std::process::Stdio::piped());
    if std::env::var_os("CUTOUT_VERBOSE").is_some() {
        eprintln!("{cmd:?}");
    }
    let mut child = cmd.spawn().context("starting ffmpeg (is it installed?)")?;
    let mut stdin = child.stdin.take().unwrap();

    // three stages on their own threads: plan (here: layout, textures, video
    // decode) -> draw (GPU or CPU) -> write (RGB into ffmpeg's pipe)
    let mut backend = pick_backend(a);
    eprintln!("backend: {}", backend.name());
    let (tx, rx) = std::sync::mpsc::sync_channel::<image::RgbaImage>(3);
    let writer = std::thread::spawn(move || -> std::io::Result<()> {
        for img in rx {
            let t0 = Instant::now();
            let bytes = if alpha { img.into_raw() } else { rgba_to_rgb(&img) };
            stdin.write_all(&bytes)?;
            if cutout_core::prof::on() {
                cutout_core::prof::add(cutout_core::prof::Stage::Write, t0.elapsed().as_nanos() as u64);
            }
        }
        Ok(())
    });
    let (ptx, prx) = std::sync::mpsc::sync_channel::<plan::FramePlan>(2);
    let drawer = std::thread::spawn(move || -> Result<()> {
        for p in prx {
            let img = cutout_core::prof::time(cutout_core::prof::Stage::Draw, || backend.render(&p))?;
            drop(p);
            let img = if img.width() != w || img.height() != h { image::imageops::crop_imm(&img, 0, 0, w, h).to_image() } else { img };
            if tx.send(img).is_err() {
                break;
            }
        }
        Ok(())
    });
    let prefetch = spawn_prefetch(&scene, assets.root.clone(), (0..n).map(|i| from + i as f32 / fps).collect());
    let t0 = Instant::now();
    let mut warned = std::collections::HashSet::new();
    for i in 0..n {
        // this frame's video textures, decoded and built a few frames ahead
        // (asking ffmpeg ourselves would fight the prefetcher for its decoder)
        if let Ok(texs) = cutout_core::prof::time(cutout_core::prof::Stage::VideoWait, || prefetch.recv()) {
            for (key, tex) in texs {
                assets.insert_tex(key, tex);
            }
        }
        let t = from + i as f32 / fps;
        let mut errs = vec![];
        let p = cutout_core::prof::time(cutout_core::prof::Stage::Plan, || plan::build(&scene, &mut assets, t, res, &mut errs));
        for e in errs {
            if warned.insert(e.clone()) {
                eprintln!("warning: {e}");
            }
        }
        if ptx.send(p).is_err() {
            break;
        }
        if i % 30 == 0 {
            eprint!("\r  frame {}/{}", i + 1, n);
        }
    }
    drop(prefetch);
    drop(ptx);
    drawer.join().map_err(|_| anyhow!("draw thread panicked"))??;
    writer.join().map_err(|_| anyhow!("writer thread panicked"))??;
    let st = child.wait()?;
    if !st.success() {
        bail!("ffmpeg failed ({st})");
    }
    if let Some(t) = &gif_tmp {
        let st = std::process::Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-nostdin", "-i"])
            .arg(&t.0)
            .arg("-i")
            .arg(&t.0)
            .args(["-lavfi", "[0:v]palettegen=stats_mode=diff[p];[1:v][p]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle", "-loop", "0"])
            .arg(out)
            .status()?;
        if !st.success() {
            bail!("ffmpeg couldn't make the GIF ({st})");
        }
    }
    let secs = t0.elapsed().as_secs_f64();
    eprintln!("\rwrote {out}: {n} frames {w}x{h} @ {fps} fps in {secs:.1} s ({:.1} ms/frame)", secs * 1000.0 / n as f64);
    if cutout_core::prof::on() {
        eprintln!("{}", cutout_core::prof::report(n));
    }
    Ok(())
}

/// The textures of the scene's own video layers, frame by frame on a thread
/// of their own (decoding through the shared frame cache), a few frames ahead
/// of the plan: ffmpeg decodes and the frames get padded and mipped while the
/// rest of the frame is planned and drawn. One message per frame, in order.
/// Stickered videos (textures keyed by their shown size) are only decoded.
/// Frames that fail here are left for the plan to report.
#[allow(clippy::type_complexity)]
fn spawn_prefetch(scene: &Scene, root: PathBuf, times: Vec<f32>) -> std::sync::mpsc::Receiver<Vec<(String, std::sync::Arc<cutout_core::raster::Tex>)>> {
    const AHEAD: usize = 3;
    let layers: Vec<_> = scene.layers.iter().filter(|l| matches!(l.kind, LayerKind::Baked(_))).cloned().collect();
    // two threads: one waits on ffmpeg, the other pads and mips what it decoded
    let (dtx, drx) = std::sync::mpsc::sync_channel::<f32>(AHEAD);
    let decode_layers = layers.clone();
    let decode_root = root.clone();
    std::thread::spawn(move || {
        let assets = Assets::new(decode_root);
        for &t in &times {
            for l in decode_layers.iter().filter(|l| l.visible_at(t)) {
                let LayerKind::Baked(s) = &l.kind else { continue };
                let path = assets.resolve(&s.path);
                if let Ok(n) = assets.video_frames(&path, s.fps) {
                    let _ = assets.video_frame(&path, s.fps, Assets::baked_frame(s, l, t, n));
                }
            }
            if dtx.send(t).is_err() {
                return;
            }
        }
    });
    let (tx, rx) = std::sync::mpsc::sync_channel(AHEAD);
    std::thread::spawn(move || {
        let mut assets = Assets::new(root);
        for t in drx {
            let mut out = vec![];
            for l in layers.iter().filter(|l| l.visible_at(t) && l.sticker.is_none()) {
                if let Ok(Some((key, tex))) = assets.layer_tex(l, t) {
                    assets.forget(&key);
                    out.push((key, tex));
                }
            }
            if tx.send(out).is_err() {
                return; // the render stopped
            }
        }
    });
    rx
}

/// The GPU when there is an adapter (and no --cpu / CUTOUT_BACKEND=cpu), else the CPU.
fn pick_backend(a: &Args) -> Box<dyn cutout_core::Backend + Send> {
    let want_cpu = a.has("cpu") || std::env::var("CUTOUT_BACKEND").is_ok_and(|v| v.eq_ignore_ascii_case("cpu"));
    if !want_cpu {
        match cutout_core::gpu::Gpu::headless() {
            Ok(g) => return Box::new(g),
            Err(e) => eprintln!("note: {e}; drawing on the CPU"),
        }
    }
    Box::new(cutout_core::cpu::Cpu)
}

/// Drop the alpha channel (what ffmpeg's rgb24 input wants), in parallel rows.
fn rgba_to_rgb(img: &image::RgbaImage) -> Vec<u8> {
    use rayon::prelude::*;
    let w = img.width() as usize;
    let mut out = vec![0u8; w * img.height() as usize * 3];
    out.par_chunks_mut(w * 3).zip(img.as_raw().par_chunks(w * 4)).for_each(|(o, i)| {
        for (o, i) in o.chunks_exact_mut(3).zip(i.chunks_exact(4)) {
            o.copy_from_slice(&i[..3]);
        }
    });
    out
}

/// ffmpeg input args and filter graph (output label [a]) for the scene's audio,
/// lined up so scene time `from` is at 0 and cut to `dur` seconds.
/// None (with a warning) if there's no audio or the file is missing.
fn audio_input(scene: &Scene, assets: &Assets, from: f32, dur: f32) -> Option<(Vec<String>, String)> {
    let ar = scene.audio.as_ref()?;
    let path = assets.resolve(&ar.path);
    if !path.is_file() {
        eprintln!("warning: audio {} not found, rendering silent", path.display());
        return None;
    }
    // file time that plays at the first rendered frame; negative means
    // the audio starts after the clip does, so delay it instead of seeking
    let start = ar.offset + from;
    let (seek, delay) = if start >= 0.0 { (start, 0.0) } else { (0.0, -start) };
    let mut input: Vec<String> = vec![];
    if seek > 0.0 {
        input.extend(["-ss".into(), format!("{seek:.4}")]);
    }
    input.extend(["-t".into(), format!("{:.4}", (dur - delay).max(0.01)), "-i".into(), path.to_string_lossy().into_owned()]);

    let mut f = vec![];
    if delay > 0.0 {
        f.push(format!("adelay={:.0}:all=1", delay * 1000.0));
    }
    // pad with silence so the stream is exactly dur long even if the file runs out
    f.push(format!("apad,atrim=end={dur:.4},asetpts=PTS-STARTPTS"));
    if from > 0.0 && delay == 0.0 {
        f.push("afade=t=in:d=0.05".into()); // cut mid-waveform: avoid a click
    }
    let fade = if dur >= 2.0 { 0.6 } else { dur * 0.3 };
    f.push(format!("afade=t=out:st={:.4}:d={fade:.4}", dur - fade));
    eprintln!("audio: {} from {start:.2} s, {dur:.2} s, fade-out {fade:.2} s", ar.path);
    Some((input, format!("[1:a]{}[a]", f.join(","))))
}

/// Mix the whole soundtrack, printing what the mixer measured.
fn mix_scene(scene: &Scene, assets: &Assets) -> Result<cutout_core::mix::Mixed> {
    let t0 = Instant::now();
    let m = cutout_core::mix::mix(scene, &assets.root, &cutout_core::mix::Cache::new())?;
    for w in &m.warnings {
        eprintln!("warning: {w}");
    }
    let s = &m.stats;
    let mut line = format!("mix: {:.2} s", m.samples.len() as f64 / 2.0 / cutout_core::mix::SR as f64);
    if scene.music.is_some() {
        line += &format!(
            " | music {}base {:+.1} dB, speech {:.1} dBFS vs music {:.1} (SNR {:.1} dB), outro {:.1} dBFS (swell +{:.1})",
            if s.draft { "(draft: no voice yet) " } else { "" },
            s.base_db,
            s.vo_active_db,
            s.speech_music_db,
            s.snr_db,
            s.outro_music_db,
            s.swell_boost_db
        );
    }
    line += &format!(" | peak {:.2} dBFS{} | {:.1} s", s.peak_db, if s.limited { " (limited)" } else { "" }, t0.elapsed().as_secs_f64());
    eprintln!("{line}");
    Ok(m)
}

fn mix_cmd(a: &Args) -> Result<()> {
    let (scene, assets) = open(&a.pos[1])?;
    let m = mix_scene(&scene, &assets)?;
    cutout_core::mix::write_wav(Path::new(&a.pos[2]), &m.samples)?;
    eprintln!("wrote {}", a.pos[2]);
    Ok(())
}

/// Like `audio_input`, for the full mix: a WAV cut to [from, from + dur]. The
/// mix is cached in renders/cache/mix/ under a hash of everything it reads (see
/// `mix_key`), so re-rendering after a picture-only edit skips it.
/// CUTOUT_NO_MIX_CACHE=1 always remixes (into a temp file).
fn mix_input(scene: &Scene, assets: &Assets, from: f32, dur: f32) -> Result<(Vec<String>, String, Option<TempFile>)> {
    let cached = std::env::var_os("CUTOUT_NO_MIX_CACHE").is_none().then(|| assets.root.join("renders/cache/mix").join(format!("{:016x}.wav", mix_key(scene, assets))));
    let (wav, tmp) = match cached {
        Some(path) if path.is_file() => {
            eprintln!("mix: cached {}", path.display());
            (path, None)
        }
        Some(path) => {
            let m = mix_scene(scene, assets)?;
            let dir = path.parent().unwrap();
            std::fs::create_dir_all(dir)?;
            let part = path.with_extension(format!("{}.part", std::process::id()));
            cutout_core::mix::write_wav(&part, &m.samples)?;
            std::fs::rename(&part, &path)?;
            prune_mix_cache(dir, 6);
            (path, None)
        }
        None => {
            let m = mix_scene(scene, assets)?;
            let tmp = TempFile(std::env::temp_dir().join(format!("cutout_mix_{}.wav", std::process::id())));
            cutout_core::mix::write_wav(&tmp.0, &m.samples)?;
            (tmp.0.clone(), Some(tmp))
        }
    };
    let mut f = vec![format!("atrim=start={from:.4}:end={:.4},asetpts=PTS-STARTPTS,apad,atrim=end={dur:.4}", from + dur)];
    if from > 0.0 {
        f.push("afade=t=in:d=0.05".into());
    }
    let input = vec!["-i".into(), wav.to_string_lossy().into_owned()];
    Ok((input, format!("[1:a]{}[a]", f.join(",")), tmp))
}

/// What the mix depends on: the scene minus purely visual keys, every file
/// its strings name (path, size, mtime), and the mixing code itself.
fn mix_key(scene: &Scene, assets: &Assets) -> u64 {
    use std::hash::{Hash, Hasher};
    const VISUAL: &[&str] = &["transform", "effects", "mask", "matte", "shadow", "glow", "sticker", "grade", "wobble", "shake", "blend", "edge", "sampling", "notes", "camera", "post", "grain", "vignette", "background"];
    fn strip(v: &mut serde_json::Value, files: &mut Vec<String>) {
        match v {
            serde_json::Value::Object(m) => {
                m.retain(|k, _| !VISUAL.contains(&k.as_str()));
                m.values_mut().for_each(|x| strip(x, files));
            }
            serde_json::Value::Array(a) => a.iter_mut().for_each(|x| strip(x, files)),
            serde_json::Value::String(s) => files.push(s.clone()),
            _ => {}
        }
    }
    let mut v = serde_json::to_value(scene).unwrap_or_default();
    let mut files = vec![];
    strip(&mut v, &mut files);
    let mut h = std::collections::hash_map::DefaultHasher::new();
    v.to_string().hash(&mut h);
    for f in files {
        let p = assets.resolve(&f);
        if let Ok(m) = std::fs::metadata(&p) {
            if m.is_file() {
                (p, m.len(), m.modified().ok()).hash(&mut h);
            }
        }
    }
    for src in [include_str!("../../core/src/mix.rs"), include_str!("../../core/src/loudnorm.rs"), include_str!("../../core/src/dsp.rs"), include_str!("../../core/src/media.rs")] {
        src.hash(&mut h);
    }
    h.finish()
}

/// Keep the `keep` newest WAVs in the mix cache.
fn prune_mix_cache(dir: &Path, keep: usize) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut v: Vec<(std::time::SystemTime, PathBuf)> = rd
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "wav"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    v.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, p) in v.into_iter().skip(keep) {
        let _ = std::fs::remove_file(p);
    }
}

struct TempFile(PathBuf);
impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn check(a: &Args) -> Result<()> {
    let path = Path::new(&a.pos[1]);
    let (scene, mut assets) = open(&a.pos[1])?;
    let mut problems = assets.missing(&scene);
    let mut warnings = vec![];
    // effects, masks, mattes, expressions, parents, repeaters
    let (fe, fw) = cutout_core::fx::check_scene(&scene);
    problems.extend(fe);
    warnings.extend(fw);
    problems.extend(cutout_core::fx::check_shaders(&assets.root, &scene));
    // a component's own params: defaults must fit their types
    if !scene.params.is_empty() {
        let raw: Option<serde_json::Value> = std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok());
        let decl: Vec<cutout_core::parts::Param> = raw.and_then(|r| serde_json::from_value(r["params"].clone()).ok()).unwrap_or_default();
        problems.extend(cutout_core::component::check_params(&decl));
    }
    // component instances: params must exist and fit their types
    for l in &scene.layers {
        if let LayerKind::Comp(c) = &l.kind {
            let p = assets.resolve(&c.path);
            let raw: Option<serde_json::Value> = std::fs::read_to_string(&p).ok().and_then(|s| serde_json::from_str(&s).ok());
            match raw {
                Some(raw) if cutout_core::component::is_component(&raw) => {
                    let decl: Vec<cutout_core::parts::Param> = serde_json::from_value(raw["params"].clone()).unwrap_or_default();
                    problems.extend(cutout_core::component::check_params(&decl).into_iter().map(|e| format!("{}: {}: {e}", l.id, c.path)));
                    problems.extend(cutout_core::component::check_instance(&l.id, &decl, &c.params));
                }
                Some(_) if !c.params.is_empty() => problems.push(format!("{}: {} has no params to set", l.id, c.path)),
                _ => {}
            }
        }
    }
    let mut ids = std::collections::HashSet::new();
    for l in &scene.layers {
        if !ids.insert(&l.id) {
            problems.push(format!("duplicate layer id \"{}\"", l.id));
        }
        let tr = &l.transform;
        let times = tr.position.keys.iter().map(|k| k.t).chain(tr.scale.keys.iter().map(|k| k.t)).chain(tr.rotation.keys.iter().map(|k| k.t)).chain(tr.opacity.keys.iter().map(|k| k.t));
        for t in times {
            if t < 0.0 || t > scene.duration + 1e-3 {
                warnings.push(format!("{}: key at {t:.2}s is outside 0..{:.2}s", l.id, scene.duration));
            }
        }
        if l.perspective < 100.0 {
            warnings.push(format!("{}: perspective {} px is very short (kit.py uses 2200)", l.id, l.perspective));
        }
        if let LayerKind::Image(s) = &l.kind {
            let dims = assets.source(&assets.resolve(&s.path)).ok().map(|i| (i.width() as f32, i.height() as f32));
            for (n, m) in s.marks.iter().enumerate() {
                if m.boxes.is_empty() {
                    warnings.push(format!("{}: highlight {} has no boxes", l.id, n + 1));
                }
                for b in &m.boxes {
                    if b[2] <= 0.0 || b[3] <= 0.0 {
                        problems.push(format!("{}: highlight {} box {b:?} has no area", l.id, n + 1));
                    } else if let Some((w, h)) = dims {
                        if b[0] < 0.0 || b[1] < 0.0 || b[0] + b[2] > w + 0.5 || b[1] + b[3] > h + 0.5 {
                            warnings.push(format!("{}: highlight {} box {b:?} leaves the {w}x{h} image", l.id, n + 1));
                        }
                    }
                }
                if m.progress.keys.iter().any(|k| !(0.0..=1.0).contains(&k.v)) {
                    warnings.push(format!("{}: highlight {} progress outside 0..1 (clamped)", l.id, n + 1));
                }
            }
        }
        warnings.extend(cutout_core::shape::check_layer(l));
        match &l.kind {
            LayerKind::Baked(b) => {
                if !(b.speed > 0.0) {
                    problems.push(format!("{}: speed must be above 0 (got {})", l.id, b.speed));
                }
                for (k, c) in b.clips.iter().enumerate() {
                    if c.e <= c.s {
                        problems.push(format!("{}: clip {} ends ({:.3}) before it starts ({:.3})", l.id, k + 1, c.e, c.s));
                    }
                    if let Some([lo, hi]) = c.hold {
                        if hi < lo {
                            warnings.push(format!("{}: clip {} holds [{lo}, {hi}], which is backwards", l.id, k + 1));
                        }
                    }
                }
                if let Some([lo, hi]) = b.hold {
                    if hi < lo {
                        warnings.push(format!("{}: hold [{lo}, {hi}] is backwards", l.id));
                    }
                }
            }
            LayerKind::Comp(c) => {
                if c.speed.keys.iter().any(|k| k.v < 0.0) {
                    warnings.push(format!("{}: negative comp speed plays the scene backwards from `start`", l.id));
                }
                let p = assets.resolve(&c.path);
                if p.is_file() {
                    if let Err(e) = Scene::load(&p) {
                        problems.push(format!("{}: {e:#}", l.id));
                    }
                }
            }
            _ => {}
        }
        if let LayerKind::Text(s) = &l.kind {
            let all = std::iter::once(s.text.as_str()).chain(s.lines.iter().map(|l| l.text.as_str()));
            for txt in all {
                if txt.contains('"') {
                    warnings.push(format!("{}: straight \" in \"{txt}\": use “ ” (curly quotes rule)", l.id));
                }
            }
            let n = cutout_core::Assets::text_at(s, 0.0).0.chars().count().max(s.lines.iter().map(|l| l.text.chars().count() + 1).sum::<usize>());
            for m in s.marks.iter().filter(|m| !m.range.has_expr() && !m.range.is_animated()) {
                let (a, b) = m.range_at(0.0);
                if a >= b || b > n {
                    problems.push(format!("{}: highlight range [{a}, {b}] is outside the text's {n} characters", l.id));
                }
            }
            if s.wrap.map_or(false, |w| w <= 0.0) {
                problems.push(format!("{}: wrap width must be positive", l.id));
            }
            if s.tail.is_some() && s.bx.is_none() {
                warnings.push(format!("{}: a bubble tail draws in the box's colors, but there is no box", l.id));
            }
            // Instagram UI covers the bottom ~20%
            for k in &tr.position.keys {
                if k.v[1] > scene.height as f32 * 0.8 && l.t_out.map_or(true, |o| k.t < o) && k.t >= l.t_in {
                    warnings.push(format!("{}: text at y={:.0} (t={:.2}s) is in the bottom 20% that Reels covers", l.id, k.v[1], k.t));
                }
            }
        }
    }
    for l in &scene.layers {
        if let LayerKind::Captions(c) = &l.kind {
            if c.max_chars == 0 {
                problems.push(format!("{}: max_chars must be at least 1", l.id));
            }
            match cutout_core::captions::words_for(&scene, &assets, c) {
                Ok(w) if w.is_empty() => warnings.push(format!("{}: captions have no words (set the scene's words or a words file)", l.id)),
                Ok(_) => {}
                Err(e) => problems.push(format!("{}: {e:#}", l.id)),
            }
            for &t in &c.clears {
                if t < 0.0 || t > scene.duration + 1e-3 {
                    warnings.push(format!("{}: clear at {t:.2}s is outside 0..{:.2}s", l.id, scene.duration));
                }
            }
        }
    }
    // build every texture once at a few times, to surface load/raster errors
    let mut errs = vec![];
    for i in 0..=4 {
        let t = scene.duration * i as f32 / 4.0;
        plan::build(&scene, &mut assets, t.min(scene.duration - 1e-3), 0.25, &mut errs);
    }
    errs.sort();
    errs.dedup();
    problems.extend(errs);
    let (aerrs, awarns) = cutout_core::mix::check(&scene, &assets.root);
    problems.extend(aerrs);
    warnings.extend(awarns);
    println!(
        "{}: v{} {}x{} @ {} fps, {:.2} s, {} layers (root {})",
        path.display(),
        scene.version,
        scene.width,
        scene.height,
        scene.fps,
        scene.duration,
        scene.layers.len(),
        assets.root.display()
    );
    for w in &warnings {
        println!("  warning: {w}");
    }
    for p in &problems {
        println!("  error: {p}");
    }
    if problems.is_empty() {
        println!("  ok");
        Ok(())
    } else {
        std::process::exit(1)
    }
}

fn bench(a: &Args) -> Result<()> {
    let (scene, mut assets) = open(&a.pos[1])?;
    let res = a.num("scale")?.unwrap_or(1.0);
    let n = scene.frame_count();
    let mut errs = vec![];
    // warm up: build every texture first so we time drawing, not loading
    let t0 = Instant::now();
    for i in 0..n {
        plan::build(&scene, &mut assets, i as f32 / scene.fps, res, &mut errs);
    }
    let load = t0.elapsed().as_secs_f64();
    let (mut tp, mut tr) = (0.0, 0.0);
    let mut worst: f64 = 0.0;
    for i in 0..n {
        let t = i as f32 / scene.fps;
        let a0 = Instant::now();
        let p = plan::build(&scene, &mut assets, t, res, &mut errs);
        let a1 = Instant::now();
        let _img = cutout_core::cpu::render(&p);
        let dt = a1.elapsed().as_secs_f64();
        tp += (a1 - a0).as_secs_f64();
        tr += dt;
        worst = worst.max(dt);
    }
    println!(
        "{n} frames at {res}x: first pass (textures) {:.0} ms; plan {:.2} ms/frame; cpu draw {:.1} ms/frame avg, {:.1} worst; {} threads",
        load * 1000.0,
        tp * 1000.0 / n as f64,
        tr * 1000.0 / n as f64,
        worst * 1000.0,
        rayon::current_num_threads()
    );
    Ok(())
}

/// `-o out.json` (or `--out`), else the scene itself.
fn out_path(a: &Args) -> (Vec<String>, PathBuf) {
    let mut pos = vec![];
    let mut out = a.flags.iter().find(|(n, _)| n == "out").and_then(|(_, v)| v.clone()).map(PathBuf::from);
    let mut it = a.pos.iter();
    while let Some(p) = it.next() {
        if p == "-o" {
            out = it.next().map(PathBuf::from);
        } else {
            pos.push(p.clone());
        }
    }
    let out = out.unwrap_or_else(|| PathBuf::from(&pos[1]));
    (pos, out)
}

fn insert_part(a: &Args) -> Result<()> {
    let (pos, out) = out_path(a);
    let (mut scene, assets) = open(&pos[1])?;
    // a file, or the name of a part on the scene's shelves ("Window")
    let named = || {
        let lib = cutout_core::library::Library::find(Some(Path::new(&pos[1])), &assets.root);
        lib.parts.iter().flat_map(|f| lib.part_files(f)).filter_map(|p| cutout_core::parts::Part::load(&p).ok()).find(|p| p.name.eq_ignore_ascii_case(&pos[2]))
    };
    let part = match named().filter(|_| !Path::new(&pos[2]).is_file()) {
        Some(p) => p,
        None => cutout_core::parts::Part::load(Path::new(&pos[2]))?,
    };
    let mut values = cutout_core::parts::Values::new();
    for kv in &pos[3..] {
        let (k, v) = kv.split_once('=').ok_or_else(|| anyhow!("expected key=value, got \"{kv}\""))?;
        values.insert(k.to_string(), part.parse_value(k, v)?);
    }
    let t = a.num("at")?.unwrap_or(0.0);
    let place = cutout_core::library::Placement { t, above: None, near: None, exact: false };
    let idx = cutout_core::parts::insert_part(&mut scene, &assets.root, &part, &values, &place)?;
    scene.save(&out)?;
    let ids: Vec<&str> = idx.iter().map(|&i| scene.layers[i].id.as_str()).collect();
    eprintln!("inserted {} at {t}s: {} -> {}", part.name, ids.join(", "), out.display());
    Ok(())
}

fn effect(a: &Args) -> Result<()> {
    let (pos, out) = out_path(a);
    let (mut scene, _) = open(&pos[1])?;
    let i = scene.layers.iter().position(|l| l.id == pos[2]).ok_or_else(|| anyhow!("no layer \"{}\"", pos[2]))?;
    let t = a.num("at")?.unwrap_or(0.0);
    if cutout_core::effects::find(&pos[3]).is_none() {
        let all: Vec<&str> = cutout_core::effects::EFFECTS.iter().map(|e| e.id).collect();
        bail!("unknown effect \"{}\" (one of: {})", pos[3], all.join(" "));
    }
    cutout_core::effects::apply(&mut scene, i, &pos[3], t).map_err(|e| anyhow!(e))?;
    scene.save(&out)?;
    eprintln!("{} on {} at {t}s -> {}", pos[3], pos[2], out.display());
    Ok(())
}

fn detach_audio(a: &Args) -> Result<()> {
    let (pos, out) = out_path(a);
    let (mut scene, assets) = open(&pos[1])?;
    let i = scene.layers.iter().position(|l| l.id == pos[2]).ok_or_else(|| anyhow!("no layer \"{}\"", pos[2]))?;
    let ai = cutout_core::link::detach_audio(&mut scene, &assets.root, i)?;
    scene.save(&out)?;
    let al = &scene.layers[ai];
    eprintln!("{} -> audio layer {}{} (link \"{}\") -> {}", pos[2], al.id, if al.hidden { ", muted like the video's audio was" } else { "" }, al.link.as_deref().unwrap_or(""), out.display());
    Ok(())
}

fn library(a: &Args) -> Result<()> {
    let p = PathBuf::from(&a.pos[1]);
    let root = scene::find_root(&p);
    let lib = cutout_core::library::Library::find(Some(&p), &root);
    match &lib.file {
        Some(f) => println!("library: {}", f.display()),
        None => println!("library: none found, one shelf per media folder"),
    }
    for s in &lib.shelves {
        let n = lib.items(s).len();
        let mode = s.insert.map_or("by file type", |m| m.label());
        println!("  shelf  {:<22} {:<36} {n:>4} files  ({mode})", s.name, s.dir);
    }
    for f in &lib.parts {
        println!("  parts  {:<22} {}", f.name, f.dir);
        for pf in lib.part_files(f) {
            match cutout_core::parts::Part::load(&pf) {
                Ok(part) => {
                    let ps: Vec<String> = part.params.iter().map(|p| format!("{}={}", p.key, p.default)).collect();
                    println!("         - {:<20} {}", part.name, ps.join(" "));
                }
                Err(e) => println!("         ! {e:#}"),
            }
        }
    }
    Ok(())
}

/// `--params 'a=1 label="two words" pts=[[0, 0], [10, 20]]'`: key=value
/// pairs split at spaces outside quotes and brackets.
fn split_params(s: &str) -> Vec<String> {
    let (mut out, mut cur, mut depth, mut quote) = (vec![], String::new(), 0i32, None::<char>);
    for ch in s.chars() {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(ch),
            (None, '[' | '{' | '(') => depth += 1,
            (None, ']' | '}' | ')') => depth -= 1,
            (None, c) if c.is_whitespace() && depth <= 0 => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                continue;
            }
            _ => {}
        }
        cur.push(ch);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// A --params value: JSON if it parses (numbers, arrays, "quoted"), a 'single-quoted' or bare string otherwise.
fn param_value(v: &str) -> serde_json::Value {
    let v = v.trim();
    if let Ok(x) = serde_json::from_str(v) {
        return x;
    }
    let bare = v.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')).unwrap_or(v);
    serde_json::json!(bare)
}

/// `cutout preview`: frames in a grid with their times, for seeing motion at a glance.
fn preview(a: &Args) -> Result<()> {
    let path = PathBuf::from(&a.pos[1]);
    let out = a.pos.iter().position(|p| p == "-o").and_then(|i| a.pos.get(i + 1)).cloned().or_else(|| a.all("out").pop()).unwrap_or_else(|| "preview.png".into());
    let raw: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?).with_context(|| format!("parsing {}", path.display()))?;
    let mut inst = serde_json::Map::new();
    for kv in a.all("params").iter().flat_map(|s| split_params(s)) {
        let (k, v) = kv.split_once('=').ok_or_else(|| anyhow!("--params wants key=value, got {kv}"))?;
        inst.insert(k.trim().to_string(), param_value(v));
    }
    let raw = std::sync::Arc::new(raw);
    let comp = cutout_core::component::is_component(&raw);
    if comp {
        let decl: Vec<cutout_core::parts::Param> = serde_json::from_value(raw["params"].clone()).context("params")?;
        inst = cutout_core::component::measured(&decl, &inst, &scene::find_root(&path), None);
    }
    if !comp && !inst.is_empty() {
        bail!("{} has no params", path.display());
    }
    let scene_at = |t: f32| -> Result<Scene> {
        if comp {
            cutout_core::component::instantiate(&raw, &inst, t)
        } else {
            Ok(serde_json::from_value((*raw).clone())?)
        }
    };
    let first = scene_at(0.0)?;
    if comp {
        for p in cutout_core::component::check_instance("--params", &first.params, &inst) {
            eprintln!("warning: {p}");
        }
    }
    let times: Vec<f32> = match a.all("times").pop() {
        Some(ts) => ts.split(',').map(|x| x.trim().parse::<f32>().with_context(|| format!("--times {x}"))).collect::<Result<_>>()?,
        None => {
            let n = a.num("frames")?.unwrap_or(8.0).max(1.0) as usize;
            (0..n).map(|i| i as f32 * first.duration / n as f32).collect()
        }
    };
    let cell_w = a.num("width")?.unwrap_or(240.0).max(32.0);
    let res = cell_w / first.width as f32;
    let (cw, ch) = ((first.width as f32 * res).round() as u32, (first.height as f32 * res).round() as u32);
    let n = times.len();
    let cols = ((n as f32 * ch as f32 / cw as f32).sqrt().ceil() as usize).clamp(1, n);
    let rows = n.div_ceil(cols);
    let (gap, label) = (6u32, 14u32);
    let (sw, sh) = (cols as u32 * (cw + gap) + gap, rows as u32 * (ch + label + gap) + gap);
    let mut sheet = image::RgbaImage::from_pixel(sw, sh, image::Rgba([34, 32, 38, 255]));
    let root = scene::find_root(&path);
    let mut assets = Assets::new(root);
    for (i, &t) in times.iter().enumerate() {
        let s = scene_at(t)?;
        let (img, errs) = cutout_core::render_still(&s, &mut assets, t, res);
        for e in errs.iter().take(3) {
            eprintln!("warning: t={t}: {e}");
        }
        let (x0, y0) = (gap + (i % cols) as u32 * (cw + gap), gap + (i / cols) as u32 * (ch + label + gap));
        // transparent parts over a checkerboard
        for (x, y, p) in img.enumerate_pixels() {
            if x >= cw || y >= ch {
                continue;
            }
            let c = if ((x / 8) + (y / 8)) % 2 == 0 { 92.0 } else { 70.0 };
            let al = p[3] as f32 / 255.0;
            let q = [0, 1, 2].map(|k| (p[k] as f32 * al + c * (1.0 - al)).round() as u8);
            sheet.put_pixel(x0 + x, y0 + y, image::Rgba([q[0], q[1], q[2], 255]));
        }
        stamp(&mut sheet, x0 + 2, y0 + ch + 3, &format!("{}  t={t:.2}s", i + 1));
    }
    sheet.save(&out).with_context(|| format!("writing {out}"))?;
    eprintln!("wrote {out} ({sw}x{sh}, {n} frames of {}x{} at t = {})", first.width, first.height, times.iter().map(|t| format!("{t:.2}")).collect::<Vec<_>>().join(", "));
    Ok(())
}

/// Tiny 3x5 pixel digits and letters (no font files needed), drawn 2x.
fn stamp(img: &mut image::RgbaImage, x: u32, y: u32, s: &str) {
    const G: &[(char, [u8; 5])] = &[
        ('0', [7, 5, 5, 5, 7]), ('1', [2, 6, 2, 2, 7]), ('2', [7, 1, 7, 4, 7]), ('3', [7, 1, 3, 1, 7]), ('4', [5, 5, 7, 1, 1]),
        ('5', [7, 4, 7, 1, 7]), ('6', [7, 4, 7, 5, 7]), ('7', [7, 1, 1, 2, 2]), ('8', [7, 5, 7, 5, 7]), ('9', [7, 5, 7, 1, 7]),
        ('.', [0, 0, 0, 0, 2]), ('t', [2, 7, 2, 2, 3]), ('=', [0, 7, 0, 7, 0]), ('s', [0, 3, 6, 3, 6]), ('-', [0, 0, 7, 0, 0]),
    ];
    let mut cx = x;
    for c in s.chars() {
        if let Some((_, rows)) = G.iter().find(|g| g.0 == c) {
            for (ry, bits) in rows.iter().enumerate() {
                for rx in 0..3 {
                    if bits & (4 >> rx) != 0 {
                        for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                            let (px, py) = (cx + rx * 2 + dx, y + ry as u32 * 2 + dy);
                            if px < img.width() && py < img.height() {
                                img.put_pixel(px, py, image::Rgba([235, 230, 220, 255]));
                            }
                        }
                    }
                }
            }
        }
        cx += 8;
    }
}

/// `cutout new component <name>`.
fn new_component(a: &Args) -> Result<()> {
    let name = &a.pos[2];
    let dir = match a.all("dir").pop() {
        Some(d) => PathBuf::from(d),
        None => {
            let cwd = std::env::current_dir()?;
            let root = scene::find_root(&cwd.join("x.json"));
            if root.join("scripts/cutout").is_dir() {
                root.join(cutout_core::library::COMPONENTS_DIR)
            } else {
                cwd.join("components")
            }
        }
    };
    std::fs::create_dir_all(&dir)?;
    let slug: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect();
    let path = dir.join(format!("{slug}.json"));
    if path.exists() {
        bail!("{} already exists", path.display());
    }
    std::fs::write(&path, cutout_core::component::scaffold(name))?;
    println!("{}", path.display());
    eprintln!("next: cutout preview {} --frames 8 -o /tmp/{slug}.png", path.display());
    Ok(())
}

fn cover(a: &Args) -> Result<()> {
    use cutout_core::project::{Project, COVER};
    let (pos, out) = out_path(a);
    let target = PathBuf::from(&pos[1]);
    // a project folder, its timeline, or any cover-like scene file
    let (file, default_out) = match Project::of(&target) {
        Some(p) if target.is_dir() || target == p.cover || target == p.timeline => (p.cover.clone(), p.cover_export_path()),
        _ if target.is_file() => (target.clone(), target.with_extension("png")),
        _ => bail!("no project at {} (a folder with <name>.json or project.json)", target.display()),
    };
    if !file.is_file() {
        bail!("{} has no {COVER}", target.display());
    }
    let out = if out == target { default_out } else { out };
    let scale = a.num("scale")?.unwrap_or(1.0);
    let t0 = Instant::now();
    let scene = Scene::load(&file)?;
    let mut assets = Assets::new(scene::find_root(&file));
    let (img, errs) = cutout_core::render_still(&scene, &mut assets, 0.0, scale);
    for e in &errs {
        eprintln!("warning: {e}");
    }
    if let Some(d) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(d)?;
    }
    img.save(&out).with_context(|| format!("writing {}", out.display()))?;
    eprintln!("wrote {} ({}x{}) in {:.0} ms", out.display(), img.width(), img.height(), t0.elapsed().as_secs_f64() * 1000.0);
    Ok(())
}

fn projects(a: &Args) -> Result<()> {
    use cutout_core::project::{self, GroupKind};
    let root = match a.pos.get(1) {
        Some(r) => PathBuf::from(r),
        None => PathBuf::from(std::env::var("HOME").unwrap_or_default()).join("Documents/Editing"),
    };
    let root = std::fs::canonicalize(&root).with_context(|| format!("{}", root.display()))?;
    for w in project::scan(&root) {
        let kind = match w.kind {
            GroupKind::Workspace => "workspace",
            GroupKind::Folder => "folder",
        };
        println!("{}  ({kind}, {})", w.name, w.dir.display());
        if let Some(l) = &w.library {
            println!("  library {}", l.strip_prefix(&w.dir).unwrap_or(l).display());
        }
        for p in &w.projects {
            println!(
                "  {:<22} {:>5}  {}x{}  {}{}{}  {}",
                p.name,
                project::duration_label(p.duration),
                p.width,
                p.height,
                if p.has_cover() { "cover" } else { "no cover" },
                if p.standalone() { ", standalone" } else { "" },
                if p.has_manifest { ", project.json" } else { "" },
                p.dir.strip_prefix(&root).unwrap_or(&p.dir).display()
            );
            if a.has("thumbs") {
                let t0 = Instant::now();
                match project::thumbnail(p, project::THUMB_PX) {
                    Ok(f) => println!("    thumbnail {} ({:.0} ms)", f.display(), t0.elapsed().as_secs_f64() * 1000.0),
                    Err(e) => println!("    thumbnail failed: {e:#}"),
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn preview_params_split_quote_aware() {
        let v = super::split_params(r#"value=40 label="two words" pts=[[0, 0], [10, 20]] name='a b' color=[40,120,220,255]"#);
        assert_eq!(v, vec!["value=40", r#"label="two words""#, "pts=[[0, 0], [10, 20]]", "name='a b'", "color=[40,120,220,255]"]);
        assert_eq!(super::param_value(r#""two words""#), serde_json::json!("two words"));
        assert_eq!(super::param_value("'a b'"), serde_json::json!("a b"));
        assert_eq!(super::param_value("[[0, 0], [10, 20]]"), serde_json::json!([[0, 0], [10, 20]]));
        assert_eq!(super::param_value("hello"), serde_json::json!("hello"));
    }
}
