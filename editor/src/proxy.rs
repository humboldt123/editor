//! Playback proxies: a low-res, short-GOP copy of every video the scene (and
//! the comps in it) plays, made in the background when a scene opens and kept
//! in renders/proxies/<hash>.mov. Playback reads them (see
//! cutout_core::assets::register_proxy); paused frames and exports always use
//! the originals.

use cutout_core::{LayerKind, Scene};
use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Proxies are this many px on their short side (never upscaled).
const SHORT_SIDE: u32 = 540;
/// Bump when the proxy settings change (old files are then made again).
const VERSION: u32 = 1;

#[derive(Default)]
pub struct Progress {
    /// Sources to make, and how many are done (or failed).
    pub total: usize,
    pub done: usize,
    /// The one being made: its name and how far along (0..1).
    pub current: Option<(String, f32)>,
    pub errors: Vec<String>,
}

#[derive(Default)]
pub struct Proxies {
    pub progress: Arc<Mutex<Progress>>,
    /// Sources already handed to a builder (this session).
    seen: Arc<Mutex<HashSet<PathBuf>>>,
}

impl Proxies {
    /// Find the scene's videos and start making the proxies that don't exist
    /// yet, all on a thread of its own: finding them reads every comp's scene
    /// file (iblis: ~0.6 s), which would stall the first seconds of playback.
    pub fn scan(&mut self, scene: &Scene, root: &Path) {
        let (scene, root) = (scene.clone(), root.to_path_buf());
        let (seen, prog) = (self.seen.clone(), self.progress.clone());
        std::thread::Builder::new()
            .name("cutout-proxies".into())
            .spawn(move || {
                let mut videos = vec![];
                collect(&scene, &root, &mut videos, &mut vec![]);
                let dir = root.join("renders/proxies");
                let mut todo = vec![];
                for v in videos {
                    if !seen.lock().unwrap().insert(v.clone()) {
                        continue;
                    }
                    let out = dir.join(format!("{}.mov", key(&v)));
                    if out.is_file() {
                        cutout_core::assets::register_proxy(&v, &out);
                    } else {
                        todo.push((v, out));
                    }
                }
                if todo.is_empty() {
                    return;
                }
                let _ = std::fs::create_dir_all(&dir);
                {
                    let mut p = prog.lock().unwrap();
                    if p.done == p.total {
                        *p = Progress::default();
                    }
                    p.total += todo.len();
                }
                for (src, out) in todo {
                    let name = src.file_name().map_or(String::new(), |n| n.to_string_lossy().to_string());
                    prog.lock().unwrap().current = Some((name.clone(), 0.0));
                    let t0 = std::time::Instant::now();
                    match make(&src, &out, &prog) {
                        Ok(()) => {
                            log::info!(target: "cutout::proxy", "proxy for {name} made in {:.1} s: {}", t0.elapsed().as_secs_f32(), out.display());
                            cutout_core::assets::register_proxy(&src, &out);
                        }
                        Err(e) => {
                            log::warn!(target: "cutout::proxy", "proxy for {name}: {e}");
                            prog.lock().unwrap().errors.push(format!("{name}: {e}"));
                        }
                    }
                    let mut p = prog.lock().unwrap();
                    p.done += 1;
                    p.current = None;
                }
            })
            .ok();
    }

    /// "Building proxies 2/5 (40%)" while running, else None.
    pub fn status(&self) -> Option<String> {
        let p = self.progress.lock().unwrap();
        if p.done >= p.total {
            return None;
        }
        let pct = p.current.as_ref().map_or(String::new(), |(_, f)| format!(" ({:.0}%)", f * 100.0));
        Some(format!("Building proxies {}/{}{pct}", p.done + 1, p.total))
    }
}

/// Every video file a scene plays, through its comps.
fn collect(scene: &Scene, root: &Path, out: &mut Vec<PathBuf>, stack: &mut Vec<PathBuf>) {
    let resolve = |p: &str| {
        let pb = PathBuf::from(p);
        if pb.is_absolute() {
            pb
        } else {
            root.join(pb)
        }
    };
    for l in &scene.layers {
        match &l.kind {
            LayerKind::Baked(b) => {
                let p = resolve(&b.path);
                if p.is_file() && !out.contains(&p) {
                    out.push(p);
                }
            }
            LayerKind::Comp(c) => {
                let p = resolve(&c.path);
                let Ok(canon) = std::fs::canonicalize(&p) else { continue };
                if stack.contains(&canon) || stack.len() > 8 {
                    continue;
                }
                if let Ok(sub) = Scene::load(&canon) {
                    let sub_root = cutout_core::scene::find_root(&canon);
                    stack.push(canon);
                    collect(&sub, &sub_root, out, stack);
                    stack.pop();
                }
            }
            _ => {}
        }
    }
}

/// File name for a source's proxy: its path, size, mtime and the settings.
fn key(src: &Path) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::fs::canonicalize(src).unwrap_or(src.to_path_buf()).hash(&mut h);
    if let Ok(m) = std::fs::metadata(src) {
        m.len().hash(&mut h);
        m.modified().ok().hash(&mut h);
    }
    (VERSION, SHORT_SIDE).hash(&mut h);
    let stem = src.file_stem().map_or(String::new(), |s| s.to_string_lossy().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').take(24).collect());
    format!("{stem}_{:016x}", h.finish())
}

/// (width, height, has alpha, duration seconds)
fn probe(src: &Path) -> Result<(u32, u32, bool, f64), String> {
    let out = std::process::Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height,pix_fmt:format=duration", "-of", "default=nw=1"])
        .arg(src)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("ffprobe: {e}"))?;
    let (mut w, mut h, mut alpha, mut dur) = (0, 0, false, 0.0);
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        match line.split_once('=') {
            Some(("width", v)) => w = v.trim().parse().unwrap_or(0),
            Some(("height", v)) => h = v.trim().parse().unwrap_or(0),
            Some(("pix_fmt", v)) => alpha = v.starts_with("yuva") || v.contains("rgba") || v.contains("argb") || v.contains("bgra") || v.contains("abgr") || v.starts_with("ya") || v.starts_with("gbrap"),
            Some(("duration", v)) => dur = v.trim().parse().unwrap_or(0.0),
            _ => {}
        }
    }
    if w == 0 || h == 0 {
        return Err(format!("ffprobe could not read {}", src.display()));
    }
    Ok((w, h, alpha, dur))
}

/// Transcode `src` to `out` (via a temp file, renamed when complete).
fn make(src: &Path, out: &Path, prog: &Arc<Mutex<Progress>>) -> Result<(), String> {
    let (w, h, alpha, dur) = probe(src)?;
    let short = w.min(h);
    let (pw, ph) = if short > SHORT_SIDE {
        let k = SHORT_SIDE as f64 / short as f64;
        let even = |v: f64| (((v * k) / 2.0).round() as u32 * 2).max(2);
        (even(w as f64), even(h as f64))
    } else {
        (w, h)
    };
    let tmp = out.with_extension("part.mov");
    // at low priority: playback and the audio mix come first
    let mut cmd = std::process::Command::new("nice");
    cmd.args(["-n", "15", "ffmpeg", "-v", "error", "-nostdin", "-y", "-threads", "4", "-i"])
        .arg(src)
        .args(["-map", "0:v:0", "-an", "-sn", "-dn", "-fps_mode", "passthrough", "-vf", &format!("scale={pw}:{ph}:flags=bicubic")]);
    if alpha {
        // intra-only with alpha
        cmd.args(["-c:v", "prores_ks", "-profile:v", "4444", "-pix_fmt", "yuva444p10le"]);
    } else {
        // short GOP, no B-frames: a seek decodes at most a few frames
        cmd.args(["-c:v", "libx264", "-preset", "veryfast", "-tune", "fastdecode", "-crf", "20", "-g", "10", "-bf", "0", "-pix_fmt", "yuv420p"]);
    }
    cmd.args(["-progress", "pipe:1", "-nostats"]).arg(&tmp);
    let mut child = cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().map_err(|e| format!("ffmpeg: {e}"))?;
    if let Some(o) = child.stdout.take() {
        for line in BufReader::new(o).lines().map_while(Result::ok) {
            if let Some(us) = line.strip_prefix("out_time_us=").and_then(|v| v.trim().parse::<f64>().ok()) {
                if dur > 0.0 {
                    if let Some(c) = &mut prog.lock().unwrap().current {
                        c.1 = (us / 1e6 / dur).clamp(0.0, 1.0) as f32;
                    }
                }
            }
        }
    }
    let res = child.wait_with_output().map_err(|e| format!("ffmpeg: {e}"))?;
    if !res.status.success() {
        let _ = std::fs::remove_file(&tmp);
        return Err(String::from_utf8_lossy(&res.stderr).lines().last().unwrap_or("ffmpeg failed").to_string());
    }
    std::fs::rename(&tmp, out).map_err(|e| format!("{e}"))
}
