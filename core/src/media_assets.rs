//! Assets for time-based layers: video frames decoded on demand by a
//! long-lived ffmpeg per source (streaming raw RGBA from a seek point, so
//! playing forward costs one decode per frame and nothing lands on disk), kept
//! in a small in-memory LRU; and the scenes behind comp layers, each drawn
//! with its own caches.

use super::{Assets, Pending};
use crate::plan::FramePlan;
use crate::raster::Tex;
use crate::scene::{BakedSpec, Layer, Scene};
use anyhow::{anyhow, Result};
use image::RgbaImage;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

/// Decoded frames kept in memory (all videos together).
const FRAME_BUDGET: usize = 512 << 20;
/// A forward jump shorter than this reads through instead of restarting ffmpeg.
const READ_THROUGH: usize = 45;
/// Decoders kept per source (two layers can play one take at different points).
const DECODERS_PER_SOURCE: usize = 3;
/// In the editor, frames decoded ahead of the one asked for.
const AHEAD: usize = 12;

pub(super) struct CompEntry {
    mtime: Option<SystemTime>,
    scene: Arc<Scene>,
    /// Taken out while the comp's plan is being built.
    assets: Option<Assets>,
}

fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

#[derive(Clone, Copy)]
struct Info {
    n: usize,
    w: u32,
    h: u32,
}

/// One ffmpeg streaming frames pos, pos+1, … of a source at a frame rate.
struct Decoder {
    child: std::process::Child,
    out: std::process::ChildStdout,
    pos: usize,
    used: u64,
}
impl Drop for Decoder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

type FrameKey = (PathBuf, u32, usize);

#[derive(Default)]
struct Frames {
    map: HashMap<FrameKey, Arc<RgbaImage>>,
    order: VecDeque<FrameKey>,
    bytes: usize,
}
impl Frames {
    fn get(&self, k: &FrameKey) -> Option<Arc<RgbaImage>> {
        self.map.get(k).cloned()
    }
    fn put(&mut self, k: FrameKey, img: Arc<RgbaImage>) {
        if self.map.contains_key(&k) {
            return;
        }
        self.bytes += img.as_raw().len();
        self.map.insert(k.clone(), img);
        self.order.push_back(k);
        while self.bytes > FRAME_BUDGET {
            let Some(old) = self.order.pop_front() else { break };
            if let Some(i) = self.map.remove(&old) {
                self.bytes -= i.as_raw().len();
            }
        }
    }
}

#[derive(Default)]
struct Video {
    infos: HashMap<(PathBuf, u32, Option<SystemTime>), Info>,
    /// Per (source, fps): its decoders, each behind its own lock.
    decoders: HashMap<(PathBuf, u32), Vec<Arc<Mutex<Option<Decoder>>>>>,
    tick: u64,
    /// Frames being decoded on worker threads (editor).
    inflight: HashSet<FrameKey>,
}

fn video() -> &'static Mutex<Video> {
    static V: OnceLock<Mutex<Video>> = OnceLock::new();
    V.get_or_init(Default::default)
}
fn frames() -> &'static Mutex<Frames> {
    static F: OnceLock<Mutex<Frames>> = OnceLock::new();
    F.get_or_init(Default::default)
}

fn start_decoder(src: &Path, fps: f32, from: usize) -> Result<Decoder> {
    let t0 = from as f64 / fps as f64;
    let mut child = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-ss", &format!("{t0:.6}"), "-i"])
        .arg(src)
        .args(["-an", "-sn", "-vf", &format!("fps={fps}"), "-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| anyhow!("ffmpeg: {e}"))?;
    let out = child.stdout.take().unwrap();
    Ok(Decoder { child, out, pos: from, used: 0 })
}

/// Decode frame i (and, with `ahead`, a few after it) into the frame cache.
fn decode(src: &Path, fps: f32, info: Info, i: usize, ahead: usize) -> Result<Arc<RgbaImage>> {
    let fk = (src.to_path_buf(), fps.to_bits(), i);
    // pick the decoder that can read forward to i soonest, else the least recently used
    let slot = {
        let mut v = video().lock().unwrap();
        v.tick += 1;
        let tick = v.tick;
        let list = v.decoders.entry((src.to_path_buf(), fps.to_bits())).or_default();
        let mut best: Option<(usize, usize)> = None; // (distance, index)
        let mut lru: Option<(u64, usize)> = None;
        for (k, d) in list.iter().enumerate() {
            let Ok(g) = d.try_lock() else { continue };
            match g.as_ref() {
                Some(dec) if dec.pos <= i && i - dec.pos < READ_THROUGH => {
                    if best.map_or(true, |b| i - dec.pos < b.0) {
                        best = Some((i - dec.pos, k));
                    }
                }
                Some(dec) => {
                    if lru.map_or(true, |l| dec.used < l.0) {
                        lru = Some((dec.used, k));
                    }
                }
                None => lru = Some((0, k)),
            }
        }
        let k = match (best, lru) {
            (Some((_, k)), _) => k,
            _ if list.len() < DECODERS_PER_SOURCE => {
                list.push(Arc::new(Mutex::new(None)));
                list.len() - 1
            }
            (None, Some((_, k))) => k,
            (None, None) => 0, // all busy: wait for the first
        };
        let s = list[k].clone();
        if let Ok(mut g) = s.try_lock() {
            if let Some(d) = g.as_mut() {
                d.used = tick;
            }
        }
        s
    };
    let mut g = slot.lock().unwrap();
    if let Some(img) = frames().lock().unwrap().get(&fk) {
        return Ok(img); // another thread got there first
    }
    let restart = g.as_ref().map_or(true, |d| !(d.pos <= i && i - d.pos < READ_THROUGH));
    if restart {
        *g = None;
        *g = Some(start_decoder(src, fps, i)?);
    }
    let dec = g.as_mut().unwrap();
    let size = info.w as usize * info.h as usize * 4;
    let mut want = None;
    let last = (i + ahead).min(info.n.saturating_sub(1)).max(i);
    while dec.pos <= last {
        let mut buf = vec![0u8; size];
        if dec.out.read_exact(&mut buf).is_err() {
            break; // the stream ended a frame or two before its stated length
        }
        let img = Arc::new(RgbaImage::from_raw(info.w, info.h, buf).unwrap());
        frames().lock().unwrap().put((src.to_path_buf(), fps.to_bits(), dec.pos), img.clone());
        if dec.pos == i {
            want = Some(img);
        }
        dec.pos += 1;
    }
    if let Some(img) = want {
        return Ok(img);
    }
    // past the real end: the last frame there is
    *g = None;
    drop(g);
    if i > 0 && (i + 3 >= info.n) {
        let f = frames().lock().unwrap().get(&(src.to_path_buf(), fps.to_bits(), i - 1));
        if let Some(f) = f {
            return Ok(f);
        }
        return decode(src, fps, Info { n: i, ..info }, i - 1, 0);
    }
    Err(anyhow!("could not decode frame {i} of {}", src.display()))
}

impl Assets {
    /// Which frame a baked layer shows at time t: (cache id, index). Cheap.
    pub(super) fn baked_id(&self, s: &BakedSpec, layer: &Layer, t: f32) -> Result<(String, usize)> {
        let path = self.resolve(&s.path);
        if path.is_dir() {
            let seq = self.sequence(&path, s.fps)?;
            let i = Self::baked_frame(s, layer, t, seq.len());
            return Ok((seq[i].display().to_string(), i));
        }
        if !path.is_file() {
            return Err(anyhow!("baked frames not found: {}", path.display()));
        }
        let info = self.video_info(&path, s.fps)?;
        let i = Self::baked_frame(s, layer, t, info.n);
        if self.background {
            // the editor decodes on a worker; the layer keeps its last frame meanwhile
            let fk = (path.clone(), s.fps.to_bits(), i);
            if frames().lock().unwrap().get(&fk).is_none() {
                if video().lock().unwrap().inflight.insert(fk.clone()) {
                    let arrived = self.arrived.clone();
                    let (busy, marker) = (self.extracting.clone(), PathBuf::from(format!("{}#{i}", path.display())));
                    busy.lock().unwrap().insert(marker.clone());
                    let fps = s.fps;
                    rayon::spawn(move || {
                        let _ = decode(&fk.0, fps, info, fk.2, AHEAD);
                        video().lock().unwrap().inflight.remove(&fk);
                        busy.lock().unwrap().remove(&marker);
                        // an empty arrival makes collect() report a change
                        arrived.lock().unwrap().push((String::new(), Err(String::new())));
                    });
                }
                return Err(anyhow::Error::new(Pending));
            }
        }
        Ok((format!("{}@{}#{i}", path.display(), s.fps), i))
    }

    /// The picture a baked layer shows at time t.
    pub(super) fn baked_image(&self, s: &BakedSpec, layer: &Layer, t: f32) -> Result<Arc<RgbaImage>> {
        let path = self.resolve(&s.path);
        if path.is_dir() {
            let seq = self.sequence(&path, s.fps)?;
            let i = Self::baked_frame(s, layer, t, seq.len());
            return self.source(&seq[i]);
        }
        let info = self.video_info(&path, s.fps)?;
        let i = Self::baked_frame(s, layer, t, info.n);
        self.video_frame(&path, s.fps, i)
    }

    /// Frame count at `fps` and size of a video (ffprobe, cached).
    fn video_info(&self, path: &Path, fps: f32) -> Result<Info> {
        let key = (path.to_path_buf(), fps.to_bits(), mtime(path));
        if let Some(i) = video().lock().unwrap().infos.get(&key) {
            return Ok(*i);
        }
        let out = std::process::Command::new("ffprobe")
            .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height:format=duration", "-of", "default=nw=1"])
            .arg(path)
            .output()
            .map_err(|e| anyhow!("ffprobe: {e}"))?;
        let (mut w, mut h, mut dur) = (0u32, 0u32, 0f64);
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            match line.split_once('=') {
                Some(("width", v)) => w = v.trim().parse().unwrap_or(0),
                Some(("height", v)) => h = v.trim().parse().unwrap_or(0),
                Some(("duration", v)) => dur = v.trim().parse().unwrap_or(0.0),
                _ => {}
            }
        }
        if w == 0 || h == 0 || dur <= 0.0 {
            return Err(anyhow!("ffprobe could not read {}", path.display()));
        }
        let info = Info { n: ((dur * fps as f64) + 1e-3).floor().max(1.0) as usize, w, h };
        video().lock().unwrap().infos.insert(key, info);
        Ok(info)
    }

    /// How many frames a video has at `fps`.
    pub fn video_frames(&self, path: &Path, fps: f32) -> Result<usize> {
        Ok(self.video_info(path, fps)?.n)
    }

    /// Frame i of a video at `fps`, decoded now if it isn't in memory.
    pub fn video_frame(&self, path: &Path, fps: f32, i: usize) -> Result<Arc<RgbaImage>> {
        if let Some(f) = frames().lock().unwrap().get(&(path.to_path_buf(), fps.to_bits(), i)) {
            return Ok(f);
        }
        let info = self.video_info(path, fps)?;
        crate::prof::time(crate::prof::Stage::Decode, || decode(path, fps, info, i, 0))
    }

    /// The scene behind a comp layer (reloaded when its file changes) and the
    /// assets that draw it, taken out until `put_comp` hands them back.
    pub(crate) fn take_comp(&mut self, path: &Path) -> Result<(Arc<Scene>, Assets)> {
        let mt = mtime(path);
        if let Some(e) = self.comps.get_mut(path) {
            if e.mtime == mt {
                if let Some(a) = e.assets.take() {
                    return Ok((e.scene.clone(), a));
                }
            }
        }
        let scene = Arc::new(Scene::load(path)?);
        let root = crate::scene::find_root(path);
        let assets = match self.comps.get_mut(path).and_then(|e| e.assets.take()) {
            Some(a) if a.root == root => a,
            _ => self.child(root),
        };
        self.comps.insert(path.to_path_buf(), CompEntry { mtime: mt, scene: scene.clone(), assets: None });
        Ok((scene, assets))
    }

    pub(crate) fn put_comp(&mut self, path: &Path, assets: Assets) {
        if let Some(e) = self.comps.get_mut(path) {
            e.assets = Some(assets);
        }
    }

    /// Assets for a nested scene: its own texture caches (layer ids may clash
    /// with ours), sharing decoded images when the repo is the same.
    fn child(&self, root: PathBuf) -> Assets {
        let same = root == self.root;
        let mut a = Assets::new(root);
        a.background = self.background;
        a.budget_bytes = self.budget_bytes / 3;
        a.sources = self.sources.clone();
        a.seqs = self.seqs.clone();
        if same {
            a.fonts = self.fonts.clone();
        }
        a
    }

    pub(super) fn comps_busy(&self) -> bool {
        self.comps.values().any(|e| e.assets.as_ref().map_or(false, |a| a.busy()))
    }

    pub(super) fn collect_comps(&mut self) -> bool {
        let mut any = false;
        for e in self.comps.values_mut() {
            if let Some(a) = &mut e.assets {
                any |= a.collect();
            }
        }
        any
    }

    /// A comp with a sticker or shadow: render its plan on the CPU and bake
    /// the look into a texture `k` texture px per layer px, like any layer.
    /// `size` is the layer's own size (the sub-scene canvas).
    pub(crate) fn comp_tex(&mut self, layer: &Layer, key: &str, plan: &FramePlan, k: f32, size: [f32; 2], cache: bool) -> Arc<Tex> {
        self.tick += 1;
        if let Some((tex, used)) = self.texs.get_mut(key) {
            *used = self.tick;
            return tex.clone();
        }
        let img = crate::prof::time(crate::prof::Stage::CompCpu, || crate::cpu::render(plan));
        let (w, h) = (img.width() as f32, img.height() as f32);
        let mut l = layer.clone();
        if let Some(s) = &mut l.sticker {
            s.scale(k);
        }
        if let Some(s) = &mut l.shadow {
            s.blur *= k;
        }
        let mut tex = Self::finish(&l, img, [0.0, 0.0], [w, h]);
        tex.size = size;
        let tex = Arc::new(tex);
        if cache {
            self.texs.insert(key.to_string(), (tex.clone(), self.tick));
            self.evict();
        }
        tex
    }
}
