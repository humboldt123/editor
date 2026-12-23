//! Assets for time-based layers: video frames decoded on demand by a
//! long-lived ffmpeg per source (streaming raw RGBA from a seek point, so
//! playing forward costs one decode per frame and nothing lands on disk), kept
//! in a small in-memory LRU; and the scenes behind comp layers, each drawn
//! with its own caches.
//!
//! The editor adds a playback mode (`set_playback`): video layers then decode
//! at the size they're shown (ffmpeg scales in the pipe), from a low-res proxy
//! when one is registered (`register_proxy`), and each layer gets a stream
//! thread that decodes ahead along its clip list (across cuts and holds) so
//! the picture keeps up with the audio clock. Nothing of this is used by the
//! CLI: renders always read the originals at full size.

use super::{Assets, Pending};
use crate::plan::FramePlan;
use crate::raster::Tex;
use crate::scene::{BakedSpec, Layer, LayerKind, Scene};
use anyhow::{anyhow, Result};
use image::RgbaImage;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

/// Decoded frames kept in memory (all videos together).
const FRAME_BUDGET: usize = 512 << 20;
/// A forward jump shorter than this reads through instead of restarting ffmpeg.
const READ_THROUGH: usize = 45;
/// Decoders kept per source (two layers can play one take at different points).
const DECODERS_PER_SOURCE: usize = 3;
/// In the editor (paused), frames decoded ahead of the one asked for.
const AHEAD: usize = 12;
/// Playback: seconds of layer time decoded ahead of the playhead.
const HORIZON: f32 = 1.2;
/// Playback: a stream with no new request for this long stops its ffmpeg.
const STREAM_IDLE: Duration = Duration::from_secs(3);
/// Paused decodes run on this many threads of their own (never on rayon's
/// pool: a decode blocks on ffmpeg, and a pool full of them stalls every
/// `par_iter` on the UI thread behind it).
const PAUSED_WORKERS: usize = 3;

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

// ---------------------------------------------------------------- playback mode

static PLAYBACK: AtomicBool = AtomicBool::new(false);
static USE_PROXIES: AtomicBool = AtomicBool::new(true);

fn proxies() -> &'static Mutex<HashMap<PathBuf, PathBuf>> {
    static P: OnceLock<Mutex<HashMap<PathBuf, PathBuf>>> = OnceLock::new();
    P.get_or_init(Default::default)
}

/// Editor: playing (video decodes at the shown size, from proxies, with
/// decode-ahead) or paused (full-size originals).
pub fn set_playback(on: bool) {
    PLAYBACK.store(on, Ordering::Relaxed);
}
pub fn playback() -> bool {
    PLAYBACK.load(Ordering::Relaxed)
}
/// Editor: whether playback may read proxies.
pub fn set_use_proxies(on: bool) {
    USE_PROXIES.store(on, Ordering::Relaxed);
}
/// Editor: `proxy` is a finished low-res copy of `original` (same timing).
pub fn register_proxy(original: &Path, proxy: &Path) {
    proxies().lock().unwrap().insert(original.to_path_buf(), proxy.to_path_buf());
}
fn proxy_for(original: &Path) -> Option<PathBuf> {
    if !USE_PROXIES.load(Ordering::Relaxed) {
        return None;
    }
    proxies().lock().unwrap().get(original).cloned()
}

/// Playback counters: frames decoded by the stream threads, and ffmpeg restarts.
pub static DECODED: AtomicU64 = AtomicU64::new(0);
pub static RESTARTS: AtomicU64 = AtomicU64::new(0);

// ---------------------------------------------------------------- decoding

/// What to decode: a file at a frame rate, scaled to w × h.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct Src {
    path: PathBuf,
    fps: u32,
    w: u32,
    h: u32,
}
impl Src {
    fn fps(&self) -> f32 {
        f32::from_bits(self.fps)
    }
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
impl Decoder {
    /// Read the next frame into the cache. None at the end of the stream.
    fn next(&mut self, src: &Src) -> Option<Arc<RgbaImage>> {
        let mut buf = vec![0u8; src.w as usize * src.h as usize * 4];
        if self.out.read_exact(&mut buf).is_err() {
            return None; // the stream ended a frame or two before its stated length
        }
        let img = Arc::new(RgbaImage::from_raw(src.w, src.h, buf).unwrap());
        frames().lock().unwrap().put((src.clone(), self.pos), img.clone());
        self.pos += 1;
        Some(img)
    }
    /// Can this decoder reach frame i by reading forward?
    fn reaches(&self, i: usize) -> bool {
        self.pos <= i && i - self.pos < READ_THROUGH
    }
}

type FrameKey = (Src, usize);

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
    fn has(&self, k: &FrameKey) -> bool {
        self.map.contains_key(k)
    }
    /// Frame i of `src` at any size (the original or its proxy), when the one
    /// asked for isn't decoded yet: the biggest there is.
    fn any_size(&self, src: &Src, alt: Option<&Path>, i: usize) -> Option<(Src, Arc<RgbaImage>)> {
        self.map
            .iter()
            .filter(|((s, k), _)| *k == i && s.fps == src.fps && (s.path == src.path || Some(s.path.as_path()) == alt))
            .max_by_key(|((s, _), _)| s.w)
            .map(|((s, _), img)| (s.clone(), img.clone()))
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
    /// Per source: its decoders, each behind its own lock.
    decoders: HashMap<Src, Vec<Arc<Mutex<Option<Decoder>>>>>,
    tick: u64,
    /// Frames being decoded on the paused-mode workers.
    inflight: HashSet<FrameKey>,
    /// Playback streams, one per (source, layer).
    streams: HashMap<(Src, String), Arc<Stream>>,
}

fn video() -> &'static Mutex<Video> {
    static V: OnceLock<Mutex<Video>> = OnceLock::new();
    V.get_or_init(Default::default)
}
fn frames() -> &'static Mutex<Frames> {
    static F: OnceLock<Mutex<Frames>> = OnceLock::new();
    F.get_or_init(Default::default)
}

fn start_decoder(src: &Src, from: usize) -> Result<Decoder> {
    let t0 = from as f64 / src.fps() as f64;
    let mut vf = format!("fps={}", src.fps());
    if let Some(full) = full_size(&src.path) {
        if full != (src.w, src.h) {
            // a preview size: ffmpeg scales in the pipe (the full size is left exactly as before)
            vf += &format!(",scale={}:{}:flags=bilinear", src.w, src.h);
        }
    }
    if let Some(f) = crate::probe::media(&src.path).ok().and_then(|m| m.color_filter()) {
        vf += &format!(",{f}");
    }
    let mut child = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-ss", &format!("{t0:.6}"), "-i"])
        .arg(&src.path)
        .args(["-an", "-sn", "-vf", &vf, "-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| anyhow!("ffmpeg: {e}"))?;
    let out = child.stdout.take().unwrap();
    RESTARTS.fetch_add(1, Ordering::Relaxed);
    Ok(Decoder { child, out, pos: from, used: 0 })
}

/// A file's own frame size, from the probe cache (any fps).
fn full_size(path: &Path) -> Option<(u32, u32)> {
    let v = video().lock().unwrap();
    v.infos.iter().find(|((p, _, _), _)| p == path).map(|(_, i)| (i.w, i.h))
}

/// Decode frame i (and, with `ahead`, a few after it) into the frame cache.
fn decode(src: &Src, n: usize, i: usize, ahead: usize) -> Result<Arc<RgbaImage>> {
    let fk = (src.clone(), i);
    // pick the decoder that can read forward to i soonest, else the least recently used
    let slot = {
        let mut v = video().lock().unwrap();
        v.tick += 1;
        let tick = v.tick;
        let list = v.decoders.entry(src.clone()).or_default();
        let mut best: Option<(usize, usize)> = None; // (distance, index)
        let mut lru: Option<(u64, usize)> = None;
        for (k, d) in list.iter().enumerate() {
            let Ok(g) = d.try_lock() else { continue };
            match g.as_ref() {
                Some(dec) if dec.reaches(i) => {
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
    if !g.as_ref().is_some_and(|d| d.reaches(i)) {
        *g = None;
        *g = Some(start_decoder(src, i)?);
    }
    let dec = g.as_mut().unwrap();
    let mut want = None;
    let last = (i + ahead).min(n.saturating_sub(1)).max(i);
    while dec.pos <= last {
        let at = dec.pos;
        let Some(img) = dec.next(src) else { break };
        if at == i {
            want = Some(img);
        }
    }
    if let Some(img) = want {
        return Ok(img);
    }
    // past the real end: the last frame there is
    *g = None;
    drop(g);
    if i > 0 && (i + 3 >= n) {
        let f = frames().lock().unwrap().get(&(src.clone(), i - 1));
        if let Some(f) = f {
            return Ok(f);
        }
        return decode(src, i, i - 1, 0);
    }
    Err(anyhow!("could not decode frame {i} of {}", src.path.display()))
}

/// The paused-mode decode workers: a small pool of their own.
fn paused_pool() -> &'static rayon::ThreadPool {
    static P: OnceLock<rayon::ThreadPool> = OnceLock::new();
    P.get_or_init(|| rayon::ThreadPoolBuilder::new().num_threads(PAUSED_WORKERS).thread_name(|i| format!("cutout-video-{i}")).build().expect("video decode threads"))
}

// ---------------------------------------------------------------- playback streams

/// A playback stream: one thread with its own ffmpeg that decodes the frames a
/// layer will show next, in the order it will show them. The UI thread
/// replaces the list every frame (from the playhead on), so a stream that
/// falls behind skips to where the playhead is instead of stalling it.
struct Stream {
    want: Mutex<StreamWant>,
    wake: Condvar,
}
struct StreamWant {
    frames: Vec<usize>,
    /// Seconds from the playhead to each frame in `frames` (when it's due), as of `since`.
    due: Vec<f32>,
    since: Instant,
    /// Bumped on every new list (the worker re-reads it between frames).
    gen: u64,
    touched: Instant,
    /// Told when a frame lands (the asking Assets' arrival list).
    arrived: Arc<Mutex<Vec<(String, std::result::Result<Tex, String>)>>>,
    n: usize,
}

fn stream_worker(src: Src, key: (Src, String), st: Arc<Stream>) {
    let mut dec: Option<Decoder> = None;
    // how long an ffmpeg restart takes to its first frame (seek + decode from the keyframe)
    let mut latency = 0.15f32;
    loop {
        let (list, due, since, gen, n, arrived) = {
            let mut g = st.want.lock().unwrap();
            loop {
                if g.touched.elapsed() > STREAM_IDLE || !playback() {
                    drop(g);
                    video().lock().unwrap().streams.remove(&key);
                    return;
                }
                let missing = {
                    let fr = frames().lock().unwrap();
                    g.frames.iter().any(|&i| !fr.has(&(src.clone(), i)))
                };
                if missing {
                    break;
                }
                g = st.wake.wait_timeout(g, Duration::from_millis(200)).unwrap().0;
            }
            (g.frames.clone(), g.due.clone(), g.since, g.gen, g.n, g.arrived.clone())
        };
        for (li, &i) in list.iter().enumerate() {
            if st.want.lock().unwrap().gen != gen {
                break; // the playhead moved on: take the new list
            }
            if frames().lock().unwrap().has(&(src.clone(), i)) {
                continue;
            }
            if !dec.as_ref().is_some_and(|d| d.reaches(i)) {
                // a restart lands this much later: don't start at a frame that will be gone by then
                let late = since.elapsed().as_secs_f32() + latency;
                if due.get(li).is_some_and(|&d| d < late) && due.get(li + 1).is_some_and(|&d| d < late) && list[li + 1..].iter().any(|&k| k > i) {
                    continue;
                }
                let t0 = Instant::now();
                dec = start_decoder(&src, i).ok();
                if let Some(d) = dec.as_mut() {
                    if d.next(&src).is_some() {
                        DECODED.fetch_add(1, Ordering::Relaxed);
                        latency = 0.7 * latency + 0.3 * t0.elapsed().as_secs_f32();
                        arrived.lock().unwrap().push((String::new(), Err(String::new())));
                        continue;
                    }
                }
            }
            let Some(d) = dec.as_mut() else { break };
            let mut got = false;
            while d.pos <= i {
                if d.next(&src).is_none() {
                    break;
                }
                DECODED.fetch_add(1, Ordering::Relaxed);
                got = true;
            }
            if !got || d.pos <= i {
                // ran off the end: show the last real frame there instead
                dec = None;
                if i + 3 >= n && i > 0 {
                    let last = frames().lock().unwrap().get(&(src.clone(), i - 1));
                    if let Some(f) = last {
                        frames().lock().unwrap().put((src.clone(), i), f);
                    }
                }
                if !frames().lock().unwrap().has(&(src.clone(), i)) {
                    // unreadable: don't spin on it
                    let mut g = st.want.lock().unwrap();
                    g.frames.retain(|&k| k != i);
                    break;
                }
            }
            // an empty arrival makes collect() report a change
            arrived.lock().unwrap().push((String::new(), Err(String::new())));
        }
    }
}

/// Ask the stream for (source, layer) to have `list` decoded, in that order.
fn want_frames(src: &Src, layer: &str, n: usize, list: Vec<usize>, due: Vec<f32>, arrived: &Arc<Mutex<Vec<(String, std::result::Result<Tex, String>)>>>) {
    let key = (src.clone(), layer.to_string());
    let st = {
        let mut v = video().lock().unwrap();
        if let Some(s) = v.streams.get(&key) {
            s.clone()
        } else {
            let st = Arc::new(Stream {
                want: Mutex::new(StreamWant { frames: vec![], due: vec![], since: Instant::now(), gen: 0, touched: Instant::now(), arrived: arrived.clone(), n }),
                wake: Condvar::new(),
            });
            v.streams.insert(key.clone(), st.clone());
            let (s2, k2, src2) = (st.clone(), key.clone(), src.clone());
            let name = format!("cutout-play-{}", layer.chars().take(12).collect::<String>());
            let _ = std::thread::Builder::new().name(name).spawn(move || stream_worker(src2, k2, s2));
            st
        }
    };
    let mut g = st.want.lock().unwrap();
    g.touched = Instant::now();
    if g.frames != list {
        g.frames = list;
        g.due = due;
        g.since = Instant::now();
        g.gen += 1;
        g.arrived = arrived.clone();
        g.n = n;
        st.wake.notify_one();
    }
}

/// Round a wanted texture scale up to a step (1/4, 1/2 or 1), allowing the
/// preview to be a little softer than shown rather than double the work.
pub(crate) fn video_scale_step(shown: f32) -> f32 {
    let s = shown / 1.5;
    if s <= 0.25 {
        0.25
    } else if s <= 0.5 {
        0.5
    } else {
        1.0
    }
}

impl Assets {
    /// What to decode for a video at scale k of its size: in playback, from
    /// the proxy if there is one (never larger than the proxy), else the
    /// original, scaled to k.
    fn video_src(&self, path: &Path, fps: f32, info: Info, k: f32) -> Result<(Src, Info)> {
        let even = |v: f32| ((v / 2.0).round() as u32 * 2).max(2);
        if self.background && playback() {
            if let Some(px) = proxy_for(path) {
                if let Ok(pi) = self.video_info(&px, fps) {
                    let (w, h) = if (k * info.w as f32) < pi.w as f32 { (even(info.w as f32 * k), even(info.h as f32 * k)) } else { (pi.w, pi.h) };
                    // timing comes from the original (the proxy keeps its timestamps)
                    return Ok((Src { path: px, fps: fps.to_bits(), w, h }, Info { n: info.n, w, h }));
                }
            }
            if k < 1.0 {
                let (w, h) = (even(info.w as f32 * k), even(info.h as f32 * k));
                return Ok((Src { path: path.to_path_buf(), fps: fps.to_bits(), w, h }, Info { n: info.n, w, h }));
            }
        }
        Ok((Src { path: path.to_path_buf(), fps: fps.to_bits(), w: info.w, h: info.h }, info))
    }

    /// Which frame a baked layer shows at time t: (cache id, index). Cheap.
    pub(super) fn baked_id(&self, s: &BakedSpec, layer: &Layer, t: f32) -> Result<(String, usize)> {
        let path = self.resolve(&s.path);
        if path.is_dir() {
            let seq = self.sequence(&path)?;
            let i = Self::baked_frame(s, layer, t, seq.len());
            return Ok((seq[i].display().to_string(), i));
        }
        if !path.is_file() {
            return Err(anyhow!("baked frames not found: {}", path.display()));
        }
        let info = self.video_info(&path, s.fps)?;
        let i = Self::baked_frame(s, layer, t, info.n);
        let (src, sinfo) = self.video_src(&path, s.fps, info, super::raster_k().min(1.0))?;
        if self.background {
            let fk = (src.clone(), i);
            let have = frames().lock().unwrap().has(&fk);
            if playback() {
                // the frames this layer shows over the next moment, across its cuts and holds
                let step = 1.0 / s.fps.max(1.0);
                let mut list: Vec<usize> = Vec::with_capacity((HORIZON / step) as usize + 1);
                let mut due: Vec<f32> = Vec::with_capacity(list.capacity());
                let mut j = 0.0;
                while j <= HORIZON {
                    let tj = t + j;
                    if layer.t_out.map_or(false, |o| tj >= o) {
                        break;
                    }
                    let k = Self::baked_frame(s, layer, tj, info.n);
                    if list.last() != Some(&k) && !list.contains(&k) {
                        list.push(k);
                        due.push(j);
                    }
                    j += step;
                }
                want_frames(&src, &layer.id, info.n, list, due, &self.arrived);
                if !have {
                    return self.fallback_id(&path, &src, s.fps, i);
                }
            } else if !have {
                // the editor decodes on a worker; the layer keeps its last frame meanwhile
                if video().lock().unwrap().inflight.insert(fk.clone()) {
                    let arrived = self.arrived.clone();
                    let (busy, marker) = (self.decoding.clone(), PathBuf::from(format!("{}#{i}", path.display())));
                    busy.lock().unwrap().insert(marker.clone());
                    let n = sinfo.n;
                    let fk2 = fk.clone();
                    paused_pool().spawn(move || {
                        let fk = fk2;
                        // skip it if the playhead has moved on and someone else decoded it
                        if !frames().lock().unwrap().has(&fk) {
                            let _ = decode(&fk.0, n, fk.1, AHEAD);
                        }
                        video().lock().unwrap().inflight.remove(&fk);
                        busy.lock().unwrap().remove(&marker);
                        arrived.lock().unwrap().push((String::new(), Err(String::new())));
                    });
                }
                return self.fallback_id(&path, &src, s.fps, i);
            }
        }
        Ok((format!("{}@{}:{}x{}#{i}", src.path.display(), s.fps, src.w, src.h), i))
    }

    /// Playback at t: start decoding the videos that come on within the next
    /// moment, so a cut from one clip to the next shows no gap. `res` is the
    /// stage's scale. (A clip that turns out to be shown at another size
    /// still has these frames to show meanwhile.)
    pub fn look_ahead(&mut self, scene: &Scene, t: f32, res: f32) {
        if !(self.background && playback()) {
            return;
        }
        for l in &scene.layers {
            if l.hidden || l.t_in <= t || l.t_in > t + HORIZON + 0.3 {
                continue;
            }
            let LayerKind::Baked(s) = &l.kind else {
                self.look_ahead_still(scene, l, res);
                continue;
            };
            let path = self.resolve(&s.path);
            if !path.is_file() {
                continue;
            }
            let Ok(info) = self.video_info(&path, s.fps) else { continue };
            let shown = l.transform.scale.eval(l.t_in).abs() * scene.camera.zoom.eval(l.t_in) * res;
            let Ok((src, _)) = self.video_src(&path, s.fps, info, video_scale_step(shown)) else { continue };
            let step = 1.0 / s.fps.max(1.0);
            let (mut list, mut due) = (vec![], vec![]);
            for j in 0..(0.6 / step) as usize + 1 {
                let tj = l.t_in + (j as f32 + 0.01) * step;
                if l.t_out.is_some_and(|o| tj >= o) {
                    break;
                }
                let k = Self::baked_frame(s, l, tj, info.n);
                if !list.contains(&k) {
                    list.push(k);
                    due.push(tj - t);
                }
            }
            want_frames(&src, &l.id, info.n, list, due, &self.arrived);
        }
    }

    /// The frame isn't decoded at the size wanted: the same frame at another
    /// size (the proxy, or the full frame) if there is one, else Pending.
    fn fallback_id(&self, path: &Path, src: &Src, fps: f32, i: usize) -> Result<(String, usize)> {
        let alt = if src.path == path { proxies().lock().unwrap().get(path).cloned() } else { Some(path.to_path_buf()) };
        match frames().lock().unwrap().any_size(src, alt.as_deref(), i) {
            Some((s, _)) => Ok((format!("{}@{}:{}x{}#{i}", s.path.display(), fps, s.w, s.h), i)),
            None => Err(anyhow::Error::new(Pending)),
        }
    }

    /// The picture a baked layer shows at time t, and how many of its pixels
    /// there are per source pixel (below 1 for a scaled-down preview frame).
    pub(super) fn baked_image(&self, s: &BakedSpec, layer: &Layer, t: f32) -> Result<(Arc<RgbaImage>, f32)> {
        let path = self.resolve(&s.path);
        if path.is_dir() {
            let seq = self.sequence(&path)?;
            let i = Self::baked_frame(s, layer, t, seq.len());
            return Ok((self.source(&seq[i])?, 1.0));
        }
        let info = self.video_info(&path, s.fps)?;
        let i = Self::baked_frame(s, layer, t, info.n);
        let (src, sinfo) = self.video_src(&path, s.fps, info, super::raster_k().min(1.0))?;
        let found = {
            let fr = frames().lock().unwrap();
            match fr.get(&(src.clone(), i)) {
                Some(f) => Some((src.clone(), f)),
                // in the editor: whatever size baked_id settled for
                None if self.background => {
                    let alt = if src.path == path { proxies().lock().unwrap().get(&path).cloned() } else { Some(path.clone()) };
                    fr.any_size(&src, alt.as_deref(), i)
                }
                None => None,
            }
        };
        let (src, img) = match found {
            Some(x) => x,
            None => {
                let img = decode(&src, sinfo.n, i, 0)?;
                (src, img)
            }
        };
        Ok((img, src.w as f32 / info.w.max(1) as f32))
    }

    /// Frame count at `fps` and size of a video (ffprobe, cached).
    fn video_info(&self, path: &Path, fps: f32) -> Result<Info> {
        let key = (path.to_path_buf(), fps.to_bits(), mtime(path));
        if let Some(i) = video().lock().unwrap().infos.get(&key) {
            return Ok(*i);
        }
        let m = crate::probe::media(path)?;
        let (w, h, dur) = (m.w, m.h, m.duration);
        if w == 0 || h == 0 || dur <= 0.0 {
            return Err(anyhow!("no video in {}", path.display()));
        }
        let info = Info { n: ((dur * fps as f64) + 1e-3).floor().max(1.0) as usize, w, h };
        video().lock().unwrap().infos.insert(key, info);
        Ok(info)
    }

    /// How many frames a video has at `fps`.
    pub fn video_frames(&self, path: &Path, fps: f32) -> Result<usize> {
        Ok(self.video_info(path, fps)?.n)
    }

    /// Frame i of a video at `fps` and full size, decoded now if it isn't in memory.
    pub fn video_frame(&self, path: &Path, fps: f32, i: usize) -> Result<Arc<RgbaImage>> {
        let info = self.video_info(path, fps)?;
        let src = Src { path: path.to_path_buf(), fps: fps.to_bits(), w: info.w, h: info.h };
        if let Some(f) = frames().lock().unwrap().get(&(src.clone(), i)) {
            return Ok(f);
        }
        crate::prof::time(crate::prof::Stage::Decode, || decode(&src, info.n, i, 0))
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
        a.small = self.small;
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
