//! Loads sources (images, fonts, frame sequences) and turns layers into
//! textures, caching both. A texture's key changes whenever anything that
//! affects its pixels changes, so the GPU backend can upload each key once.

use crate::raster::{self, Tex};
use crate::scene::{BakedSpec, ImageSpec, Layer, LayerKind, SolidSpec, TextSpec};
use anyhow::{anyhow, Context, Result};
use image::RgbaImage;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

type Shared<T> = Arc<Mutex<T>>;

#[path = "media_assets.rs"]
mod media_assets;
pub(crate) use media_assets::video_scale_step;
pub use media_assets::{playback, register_proxy, set_playback, set_use_proxies, DECODED, RESTARTS};

pub struct Assets {
    pub root: PathBuf,
    sources: Shared<HashMap<PathBuf, Arc<RgbaImage>>>,
    texs: HashMap<String, (Arc<Tex>, u64)>,
    fonts: Shared<HashMap<String, ab_glyph::FontArc>>,
    seqs: Shared<HashMap<PathBuf, Arc<Vec<PathBuf>>>>,
    tick: u64,
    /// Texture memory to keep before evicting least-recently-used ones.
    pub budget_bytes: usize,
    /// Editor mode: slow work (image textures, video frame extraction) runs on
    /// worker threads and the layer keeps its previous texture until it's done.
    pub background: bool,
    pending: Shared<HashSet<String>>,
    arrived: Shared<Vec<(String, std::result::Result<Tex, String>)>>,
    extracting: Shared<HashSet<PathBuf>>,
    failed: HashMap<String, String>,
    /// Last texture shown per layer id, shown while a new one builds.
    stale: HashMap<String, (String, Arc<Tex>)>,
    fresh: bool,
    /// Caption words: files cached by mtime, plus the editor's live copy of the scene's words.
    pub captions: crate::captions::Cache,
    /// Nested scenes (comp layers) by canonical path, each with its own caches.
    comps: HashMap<PathBuf, media_assets::CompEntry>,
    /// Layers drawn with a stale texture (or none) because theirs is still
    /// loading, since the last reset; a comp drawn then isn't cached.
    pub(crate) loading: u32,
}

/// Returned (inside anyhow) while a video's frames are still being extracted.
#[derive(Debug)]
pub struct Pending;
impl std::fmt::Display for Pending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("still loading")
    }
}
impl std::error::Error for Pending {}

const MARGIN: f32 = 4.0;

/// Background texture builds (editor) run on a pool of their own: queued on
/// rayon's global pool, hundreds of them (a scene's prebuild) would stall
/// every `par_iter` the UI thread runs while drawing (blurs, comps) behind them.
fn build_pool() -> &'static rayon::ThreadPool {
    static P: std::sync::OnceLock<rayon::ThreadPool> = std::sync::OnceLock::new();
    P.get_or_init(|| {
        let n = std::thread::available_parallelism().map_or(4, |n| n.get()).saturating_sub(2).max(2);
        rayon::ThreadPoolBuilder::new().num_threads(n).thread_name(|i| format!("cutout-build-{i}")).build().expect("texture build threads")
    })
}

impl Assets {
    pub fn new(root: impl Into<PathBuf>) -> Assets {
        Assets {
            root: root.into(),
            sources: Default::default(),
            texs: HashMap::new(),
            fonts: Default::default(),
            seqs: Default::default(),
            tick: 0,
            budget_bytes: 1500 << 20,
            background: false,
            pending: Default::default(),
            arrived: Default::default(),
            extracting: Default::default(),
            failed: HashMap::new(),
            stale: HashMap::new(),
            fresh: false,
            captions: Default::default(),
            comps: HashMap::new(),
            loading: 0,
        }
    }

    /// A copy sharing the source/font/frame caches, for building on another thread.
    fn worker(&self) -> Assets {
        let mut w = Assets::new(self.root.clone());
        w.sources = self.sources.clone();
        w.fonts = self.fonts.clone();
        w.seqs = self.seqs.clone();
        w
    }

    /// Is background work still running? (The editor keeps repainting while so.)
    pub fn busy(&self) -> bool {
        !self.pending.lock().unwrap().is_empty() || !self.extracting.lock().unwrap().is_empty() || self.comps_busy()
    }

    /// Take finished background builds into the cache. True when anything new
    /// arrived since the last call (the frame should be drawn again).
    pub fn collect(&mut self) -> bool {
        if self.collect_comps() {
            self.fresh = true;
        }
        let done: Vec<_> = std::mem::take(&mut *self.arrived.lock().unwrap());
        for (k, r) in done {
            if k.is_empty() {
                // a video finished extracting
                self.fresh = true;
                continue;
            }
            self.pending.lock().unwrap().remove(&k);
            match r {
                Ok(t) => {
                    self.tick += 1;
                    self.texs.insert(k, (Arc::new(t), self.tick));
                }
                Err(e) => {
                    self.failed.insert(k, e);
                }
            }
            self.fresh = true;
        }
        std::mem::take(&mut self.fresh)
    }

    fn spawn_build(&self, key: String, layer: Layer, t: f32) {
        if !self.pending.lock().unwrap().insert(key.clone()) {
            return;
        }
        let w = self.worker();
        let arrived = self.arrived.clone();
        // the texture is built as keyed: at this raster scale, marks at this shown scale
        let (k, shown) = (raster_k(), crate::marks::shown_scale());
        build_pool().spawn(move || {
            let r = crate::marks::with_shown_scale(shown, || with_raster_k(k, || w.build(&layer, t))).map_err(|e| format!("layer \"{}\": {e:#}", layer.id));
            arrived.lock().unwrap().push((key, r));
        });
    }

    pub fn resolve(&self, p: &str) -> PathBuf {
        let pb = PathBuf::from(p);
        if pb.is_absolute() {
            pb
        } else {
            self.root.join(pb)
        }
    }

    /// Decoded source image (straight alpha), cached by path.
    pub fn source(&self, path: &Path) -> Result<Arc<RgbaImage>> {
        if let Some(i) = self.sources.lock().unwrap().get(path) {
            return Ok(i.clone());
        }
        let img = image::open(path).with_context(|| format!("opening {}", path.display()))?.to_rgba8();
        let img = Arc::new(img);
        self.sources.lock().unwrap().insert(path.to_path_buf(), img.clone());
        Ok(img)
    }

    /// Decode a set of images on worker threads (the editor calls this before first draw).
    pub fn preload(&self, paths: &[PathBuf]) {
        use rayon::prelude::*;
        paths.par_iter().for_each(|p| {
            let _ = self.source(p);
        });
    }

    pub fn font(&self, name: &str) -> Result<ab_glyph::FontArc> {
        if let Some(f) = self.fonts.lock().unwrap().get(name) {
            return Ok(f.clone());
        }
        let path = match name {
            "serif" => self.root.join("assets/fonts/InstrumentSerif.ttf"),
            "mono" => self.root.join("assets/fonts/LMMono10.otf"),
            p => self.resolve(p),
        };
        let bytes = std::fs::read(&path).with_context(|| format!("font {}", path.display()))?;
        let f = ab_glyph::FontArc::try_from_vec(bytes).map_err(|e| anyhow!("font {}: {e}", path.display()))?;
        self.fonts.lock().unwrap().insert(name.to_string(), f.clone());
        Ok(f)
    }

    /// Frames of a baked layer: a folder of PNGs, or a video file whose
    /// frames are extracted once (at the layer's fps, alpha kept) into
    /// renders/cache/baked/.
    pub fn sequence(&self, path: &Path, fps: f32) -> Result<Arc<Vec<PathBuf>>> {
        let key = PathBuf::from(format!("{}@{fps}", path.display()));
        let mut seqs = self.seqs.lock().unwrap();
        if let Some(s) = seqs.get(&key) {
            return Ok(s.clone());
        }
        let dir = if path.is_dir() {
            path.to_path_buf()
        } else if path.is_file() {
            if self.background && !self.extracted(path, fps)?.is_dir() {
                let ex = self.extracting.clone();
                if ex.lock().unwrap().insert(path.to_path_buf()) {
                    let w = self.worker();
                    let (p, fresh_flag) = (path.to_path_buf(), self.arrived.clone());
                    std::thread::spawn(move || {
                        let _ = w.extract_video(&p, fps);
                        ex.lock().unwrap().remove(&p);
                        // an empty arrival makes collect() report a change
                        fresh_flag.lock().unwrap().push((String::new(), Err(String::new())));
                    });
                }
                return Err(anyhow::Error::new(Pending));
            }
            self.extract_video(path, fps)?
        } else {
            return Err(anyhow!("baked frames not found: {}", path.display()));
        };
        let mut v: Vec<PathBuf> = std::fs::read_dir(&dir)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().map_or(false, |e| e.eq_ignore_ascii_case("png")))
            .collect();
        v.sort();
        if v.is_empty() {
            return Err(anyhow!("no PNG frames in {}", dir.display()));
        }
        let v = Arc::new(v);
        seqs.insert(key, v.clone());
        Ok(v)
    }

    /// Where a video's frames go (whether or not they're there yet).
    fn extracted(&self, path: &Path, fps: f32) -> Result<PathBuf> {
        use std::hash::{Hash, Hasher};
        let meta = std::fs::metadata(path)?;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        path.hash(&mut h);
        meta.len().hash(&mut h);
        meta.modified().ok().hash(&mut h);
        fps.to_bits().hash(&mut h);
        let stem = path.file_stem().map_or("video".into(), |s| s.to_string_lossy().to_string());
        Ok(self.root.join("renders/cache/baked").join(format!("{stem}_{:012x}", h.finish() & 0xffff_ffff_ffff)))
    }

    fn extract_video(&self, path: &Path, fps: f32) -> Result<PathBuf> {
        let dir = self.extracted(path, fps)?;
        if dir.is_dir() {
            return Ok(dir);
        }
        self.extract_into(path, fps, dir)
    }

    fn extract_into(&self, path: &Path, fps: f32, dir: PathBuf) -> Result<PathBuf> {
        let tmp = dir.with_extension("partial");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp)?;
        let out = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-i"])
            .arg(path)
            .args(["-vf", &format!("fps={fps}"), "-pix_fmt", "rgba"])
            .arg(tmp.join("%05d.png"))
            .output()
            .map_err(|e| anyhow!("ffmpeg: {e}"))?;
        if !out.status.success() {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(anyhow!("ffmpeg could not read {}: {}", path.display(), String::from_utf8_lossy(&out.stderr).trim()));
        }
        std::fs::rename(&tmp, &dir)?;
        Ok(dir)
    }

    /// Text after substituting the layer's counter at time t.
    pub fn text_at(spec: &TextSpec, t: f32) -> (String, Vec<String>) {
        let val = spec.value.as_ref().map(|tr| raster::thousands(tr.eval(t).floor() as i64));
        let sub = |s: &str| {
            let s = crate::expr::subst_text(s, t);
            match &val {
                Some(v) => s.replace("{value}", v),
                None => s,
            }
        };
        (sub(&spec.text), spec.lines.iter().map(|l| sub(&l.text)).collect())
    }

    pub(crate) fn shadow_sigma(layer: &Layer) -> Option<f32> {
        let sh = layer.shadow.as_ref()?;
        let mut max_scale = layer.transform.scale.keys.iter().map(|k| k.v.abs()).fold(0.05f32, f32::max);
        if let Some(xy) = &layer.transform.scale_xy {
            max_scale *= xy.keys.iter().map(|k| k.v[0].abs().max(k.v[1].abs())).fold(0.05f32, f32::max);
        }
        Some((sh.blur / max_scale).clamp(0.0, 40.0))
    }

    /// Glow blur in layer px.
    pub(crate) fn glow_sigma(layer: &Layer) -> Option<f32> {
        layer.glow.as_ref().map(|g| g.radius.clamp(0.0, 200.0))
    }

    /// Which baked frame shows at time t (speed, clip list and holds applied).
    pub fn baked_frame(spec: &BakedSpec, layer: &Layer, t: f32, n: usize) -> usize {
        let src = layer.picture_time(t, spec.fps);
        let i = (src * spec.fps + 1e-4).floor().max(0.0) as usize;
        if spec.looped && spec.clips.is_empty() {
            i % n.max(1)
        } else {
            i.min(n.max(1) - 1)
        }
    }

    /// The texture key a layer shows at time t (cheap; no pixel work).
    /// The part of a texture key from the layer's look (sticker, shadow and glow blur, early grade, corners).
    pub(crate) fn key_style(&self, layer: &Layer, t: f32) -> Result<String> {
        let mut style = serde_json::to_string(&(&layer.sticker, Self::shadow_sigma(layer).map(|s| (s * 100.0).round() as i32)))?;
        if let Some(g) = Self::glow_sigma(layer) {
            style += &format!("|glow{}", (g * 100.0).round() as i32);
        }
        if let Some(g) = Self::early_grade(layer, t) {
            style += &format!("|grade{g:?}");
        }
        if let LayerKind::Baked(b) = &layer.kind {
            if b.radius > 0.0 {
                style += &format!("|r{}", b.radius);
            }
        }
        Ok(style)
    }

    pub fn key_for(&self, layer: &Layer, t: f32) -> Result<String> {
        let mut style = self.key_style(layer, t)?;
        let k = raster_k();
        if k != 1.0 {
            style += &format!("|x{k}");
        }
        Ok(match &layer.kind {
            LayerKind::Image(s) if !s.marks.is_empty() => {
                let unit = (crate::marks::unit(layer) * 100.0).round() as i32;
                format!("img|{}|{style}|mk{unit}", serde_json::to_string(&crate::marks::spec_at(s, t))?)
            }
            LayerKind::Image(s) if s.is_flipbook() || s.tile.as_ref().map_or(false, |k| k.offset.is_animated() || k.offset.has_expr()) => {
                let (p, cell) = self.flip_frame(s, layer, t)?;
                let off = s.tile.as_ref().map(|k| k.offset.eval(t));
                format!("img|{}|{style}|f{p}|{cell:?}|{off:?}", serde_json::to_string(s)?)
            }
            LayerKind::Image(s) => format!("img|{}|{style}", serde_json::to_string(s)?),
            // the resolved fill too: expressions can differ per repeater copy at one time
            LayerKind::Solid(s) if s.fill.as_ref().map_or(false, |f| f.animated()) => format!("solid|{}|{style}|t{}|{}", serde_json::to_string(s)?, (t * 1000.0).round() as i64, serde_json::to_string(&s.fill.as_ref().map(|f| f.at_time(t)))?),
            LayerKind::Solid(s) => format!("solid|{}|{style}", serde_json::to_string(s)?),
            LayerKind::Text(s) => {
                let (a, b) = Self::text_at(s, t);
                let mut s2 = s.resolved(t);
                s2.value = None;
                format!("text|{}|{a:?}|{b:?}|{style}{}", serde_json::to_string(&s2)?, crate::textfx::key_state(s, t))
            }
            LayerKind::Baked(s) => {
                let (frame, i) = self.baked_id(s, layer, t)?;
                format!("baked|{frame}|{i}|{style}")
            }
            LayerKind::Shape(s) => format!("shape|{}|{style}", serde_json::to_string(&s.at(t))?),
            LayerKind::Shader(s) => {
                let (code, u) = self.shader_at(layer, s, t)?;
                format!("shader|{:016x}|{}|{style}", crate::comp::str_hash(&code), u.key())
            }
            LayerKind::Captions(_) => anyhow::bail!("caption textures are keyed per frame by captions::layer_tex"),
            LayerKind::Comp(_) => return Err(anyhow!("comp layers are drawn from their scene's plan")),
            LayerKind::Adjustment(_) | LayerKind::Group(_) | LayerKind::Audio(_) => return Err(anyhow!("{} layers have no picture of their own", layer.type_name())),
        })
    }

    /// The texture a layer shows at time t, building it if needed. In
    /// background mode an image whose texture isn't ready yet shows its
    /// previous texture (or nothing, the first time): Ok(None).
    pub fn layer_tex(&mut self, layer: &Layer, t: f32) -> Result<Option<(String, Arc<Tex>)>> {
        let key = match self.key_for(layer, t) {
            Ok(k) => k,
            Err(e) if e.downcast_ref::<Pending>().is_some() => {
                self.loading += 1;
                return Ok(self.stale.get(&layer.id).cloned());
            }
            Err(e) => return Err(e),
        };
        self.tick += 1;
        if let Some((tex, used)) = self.texs.get_mut(&key) {
            *used = self.tick;
            let tex = tex.clone();
            self.stale.insert(layer.id.clone(), (key.clone(), tex.clone()));
            return Ok(Some((key, tex)));
        }
        if let Some(e) = self.failed.get(&key) {
            return Err(anyhow!("{e}"));
        }
        if self.background && matches!(layer.kind, LayerKind::Image(_)) {
            self.spawn_build(key, layer.clone(), t);
            self.loading += 1;
            return Ok(self.stale.get(&layer.id).cloned());
        }
        if let Some((k, tex)) = self.stale.get(&layer.id) {
            if *k == key {
                return Ok(Some((key, tex.clone())));
            }
        }
        let tex = Arc::new(crate::prof::tex(|| format!("{} {}", layer.type_name(), layer.id), || self.build(layer, t)).with_context(|| format!("layer \"{}\"", layer.id))?);
        // video frames in playback go by once: only the one on screen is kept (in `stale`)
        if !(self.background && media_assets::playback() && matches!(layer.kind, LayerKind::Baked(_))) {
            self.texs.insert(key.clone(), (tex.clone(), self.tick));
        }
        self.stale.insert(layer.id.clone(), (key.clone(), tex.clone()));
        self.evict();
        Ok(Some((key, tex)))
    }

    /// Build, on worker threads, every texture the scene shows at the given
    /// times that is not cached yet. Errors are left for the draw to report.
    pub fn prebuild(&mut self, scene: &crate::scene::Scene, times: &[f32]) {
        use rayon::prelude::*;
        let mut todo: Vec<(String, &Layer, f32)> = vec![];
        let mut seen = std::collections::HashSet::new();
        for &t in times {
            // the editor decodes video frames when they're drawn (a frame per prebuild time
            // would start hundreds of seeking decoders before anything shows)
            for l in scene.layers.iter().filter(|l| l.visible_at(t) && !(self.background && matches!(l.kind, LayerKind::Baked(_)))) {
                if let Ok(k) = self.key_for(l, t) {
                    if !self.texs.contains_key(&k) && seen.insert(k.clone()) {
                        todo.push((k, l, t));
                    }
                }
            }
        }
        if self.background {
            for (k, l, t) in todo {
                self.spawn_build(k, l.clone(), t);
            }
            return;
        }
        let built: Vec<(String, Option<Tex>)> = todo.par_iter().map(|(k, l, t)| (k.clone(), self.build(l, *t).ok())).collect();
        for (k, tex) in built.into_iter() {
            if let Some(tex) = tex {
                self.tick += 1;
                self.texs.insert(k, (Arc::new(tex), self.tick));
            }
        }
        self.evict();
    }

    /// Put a texture built elsewhere (another thread's Assets) in the cache.
    pub fn insert_tex(&mut self, key: String, tex: Arc<Tex>) {
        self.tick += 1;
        self.texs.insert(key, (tex, self.tick));
        self.evict();
    }

    pub fn cached(&self, key: &str) -> bool {
        self.texs.contains_key(key)
    }

    fn evict(&mut self) {
        let total: usize = self.texs.values().map(|(t, _)| t.bytes()).sum();
        if total <= self.budget_bytes {
            return;
        }
        let mut v: Vec<(String, u64, usize)> = self.texs.iter().map(|(k, (t, u))| (k.clone(), *u, t.bytes())).collect();
        v.sort_by_key(|x| x.1);
        let mut over = total - self.budget_bytes * 3 / 4;
        for (k, used, b) in v {
            if over == 0 || used + 64 > self.tick {
                break;
            }
            self.texs.remove(&k);
            over = over.saturating_sub(b);
        }
    }

    /// Drop textures not used for a while (keys that went stale after edits).
    pub fn forget(&mut self, key: &str) {
        self.texs.remove(key);
        self.failed.remove(key);
    }

    /// Padding in texture px; `layer`'s sticker is already scaled, blurs aren't.
    fn pad_for_k(layer: &Layer, k: f32) -> u32 {
        let mut p = 2.0;
        if let Some(s) = &layer.sticker {
            p += s.reach() + 4.0;
        }
        if let Some(sig) = Self::shadow_sigma(layer) {
            p += (sig * k * 3.0).ceil() + 1.0;
        }
        if let Some(sig) = Self::glow_sigma(layer) {
            p += (sig * k * 3.0).ceil() + 1.0;
        }
        p.ceil() as u32
    }

    /// The grade baked into the texture (before the sticker), when the layer asks for that.
    pub fn early_grade(layer: &Layer, t: f32) -> Option<[f32; 7]> {
        if !layer.grade_before_sticker {
            return None;
        }
        layer.grade.as_ref().and_then(|g| g.at(t))
    }

    pub(crate) fn finish(layer: &Layer, img: RgbaImage, origin: [f32; 2], size: [f32; 2]) -> Tex {
        Self::finish_t(layer, img, origin, size, 0.0)
    }

    /// Round corners and grade-before-sticker, then pad, sticker, shadow and glow masks.
    /// Under `with_raster_k(k)` the texture has k px per layer px (the
    /// picture is resized first unless it was laid out at that size).
    pub(crate) fn with_prescaled<R>(f: impl FnOnce() -> R) -> R {
        PRESCALED.with(|c| c.set(true));
        let r = f();
        PRESCALED.with(|c| c.set(false));
        r
    }

    pub(crate) fn finish_t(layer: &Layer, img: RgbaImage, origin: [f32; 2], size: [f32; 2], t: f32) -> Tex {
        Self::finish_cow(layer, std::borrow::Cow::Owned(img), origin, size, t)
    }

    /// finish_t for a picture that may be shared (a decoded video frame): it is
    /// only copied when something changes it before the padding.
    fn finish_cow(layer: &Layer, mut img: std::borrow::Cow<'_, RgbaImage>, mut origin: [f32; 2], mut size: [f32; 2], t: f32) -> Tex {
        let k = raster_k();
        let scaled;
        let layer = if k != 1.0 {
            if PRESCALED.with(|c| c.get()) {
                size = [size[0] / k, size[1] / k];
            } else {
                let (nw, nh) = (((img.width() as f32) * k).round().max(1.0) as u32, ((img.height() as f32) * k).round().max(1.0) as u32);
                img = std::borrow::Cow::Owned(image::imageops::resize(&*img, nw, nh, image::imageops::FilterType::Triangle));
                origin = [origin[0] * k, origin[1] * k];
            }
            let mut l = layer.clone();
            if let Some(st) = &mut l.sticker {
                st.scale(k);
            }
            scaled = l;
            &scaled
        } else {
            layer
        };
        let radius = k * match &layer.kind {
            LayerKind::Image(s) => s.radius,
            LayerKind::Baked(s) => s.radius,
            LayerKind::Comp(s) => s.radius,
            _ => 0.0,
        };
        let tsize = [size[0] * k, size[1] * k];
        if radius > 0.0 {
            raster::round_corners(img.to_mut(), origin, tsize, radius);
        }
        if let Some(g) = Self::early_grade(layer, t) {
            for p in img.to_mut().pixels_mut() {
                let c = crate::scene::grade_rgb([p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0], &g);
                for k in 0..3 {
                    p[k] = (c[k] * 255.0).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
        let p = Self::pad_for_k(layer, k);
        let mut img = raster::pad(&img, p);
        if let Some(s) = &layer.sticker {
            let mut next = Some(s);
            while let Some(st) = next {
                raster::sticker(&mut img, st, k);
                next = st.outer.as_deref();
            }
        }
        raster::make_tex_glow(&img, [origin[0] + p as f32, origin[1] + p as f32], size, Self::shadow_sigma(layer).map(|v| v * k), Self::glow_sigma(layer).map(|v| v * k))
    }

    fn build(&self, layer: &Layer, t: f32) -> Result<Tex> {
        match &layer.kind {
            LayerKind::Image(s) => self.build_image(layer, s, t),
            LayerKind::Solid(s) => Ok(Self::build_solid(layer, s, t)),
            LayerKind::Shader(s) => {
                let (code, u) = self.shader_at(layer, s, t)?;
                let k = raster_k();
                let size = [(s.size[0] * k).round().max(1.0) as u32, (s.size[1] * k).round().max(1.0) as u32];
                let u = crate::shader::Uniforms { resolution: [size[0] as f32, size[1] as f32], ..u };
                let img = crate::shader::run(&code, size, &u, None).map_err(|e| anyhow!("{}: {e:#}", layer.id))?;
                let _ = k;
                Ok(Self::finish_t(layer, img, [0.0, 0.0], s.size, t))
            }
            LayerKind::Text(s) => self.build_text(layer, s, t),
            LayerKind::Baked(s) => {
                let (img, k) = self.baked_image(s, layer, t)?;
                let size = [img.width() as f32, img.height() as f32];
                if k == 1.0 {
                    return Ok(Self::finish_cow(layer, std::borrow::Cow::Borrowed(&*img), [0.0, 0.0], size, t));
                }
                // a preview frame decoded at k px per source px: the layer keeps its full size
                Ok(with_raster_k(k, || {
                    PRESCALED.with(|c| c.set(true));
                    let tex = Self::finish_cow(layer, std::borrow::Cow::Borrowed(&*img), [0.0, 0.0], size, t);
                    PRESCALED.with(|c| c.set(false));
                    tex
                }))
            }
            LayerKind::Shape(s) => {
                let (img, origin) = crate::shape::rasterize(&s.at(t)).ok_or_else(|| anyhow!("shape too large"))?;
                Ok(Self::finish_t(layer, img, origin, s.box_size_at(t), t))
            }
            LayerKind::Captions(_) => Err(anyhow!("captions are built by captions::layer_tex")),
            LayerKind::Comp(_) => Err(anyhow!("comp layers are drawn from their scene's plan")),
            LayerKind::Adjustment(_) | LayerKind::Group(_) | LayerKind::Audio(_) => Err(anyhow!("{} layers have no picture of their own", layer.type_name())),
        }
    }

    /// A shader layer's code and uniforms at t.
    pub fn shader_at(&self, layer: &Layer, s: &crate::shader::ShaderSpec, t: f32) -> Result<(String, crate::shader::Uniforms)> {
        let code = crate::shader::source(&s.code, |p| self.resolve(p))?;
        let ps: Vec<f32> = s.params.iter().map(|p| p.eval(t)).collect();
        let cs: Vec<[f32; 4]> = s.colors.iter().map(|c| c.eval(t).map(|v| v as f32 / 255.0)).collect();
        let size = [s.size[0].round().max(1.0) as u32, s.size[1].round().max(1.0) as u32];
        Ok((code, crate::shader::Uniforms::new(size, t, t - layer.t_in, &ps, &cs)))
    }

    /// A flipbook's frame at t: the file, and the sheet cell [x, y, w, h] if any.
    pub fn flip_frame(&self, s: &ImageSpec, layer: &Layer, t: f32) -> Result<(String, Option<[f32; 4]>)> {
        let i = s.frame_index(t, layer.t_in);
        let files = match &s.frames {
            crate::scene::Frames::None => vec![s.path.clone()],
            crate::scene::Frames::List(l) => l.clone(),
            crate::scene::Frames::Glob(g) => self.glob(g)?,
        };
        if files.is_empty() {
            return Err(anyhow!("{}: no flipbook frames", layer.id));
        }
        let Some(sh) = s.sheet else {
            return Ok((files[i.rem_euclid(files.len() as i64) as usize].clone(), None));
        };
        let n = sh.count.unwrap_or(sh.cols * sh.rows).max(1) as i64;
        let k = i.rem_euclid(n) as u32;
        let src = self.source(&self.resolve(&files[0]))?;
        let (cw, ch) = (src.width() as f32 / sh.cols.max(1) as f32, src.height() as f32 / sh.rows.max(1) as f32);
        Ok((files[0].clone(), Some([(k % sh.cols.max(1)) as f32 * cw, (k / sh.cols.max(1)) as f32 * ch, cw, ch])))
    }

    /// Files matching a pattern with `*` / `?` in its file name, sorted.
    fn glob(&self, pat: &str) -> Result<Vec<String>> {
        use std::sync::Mutex;
        static CACHE: Mutex<Option<std::collections::HashMap<String, Vec<String>>>> = Mutex::new(None);
        if let Some(v) = CACHE.lock().unwrap().get_or_insert_with(Default::default).get(pat) {
            return Ok(v.clone());
        }
        let (dir, name) = match pat.rfind('/') {
            Some(k) => (&pat[..k], &pat[k + 1..]),
            None => (".", pat),
        };
        fn matches(p: &[u8], s: &[u8]) -> bool {
            match (p.first(), s.first()) {
                (None, None) => true,
                (Some(b'*'), _) => matches(&p[1..], s) || (!s.is_empty() && matches(p, &s[1..])),
                (Some(b'?'), Some(_)) => matches(&p[1..], &s[1..]),
                (Some(a), Some(b)) if a == b => matches(&p[1..], &s[1..]),
                _ => false,
            }
        }
        let rd = std::fs::read_dir(self.resolve(dir)).map_err(|e| anyhow!("flipbook {pat}: {e}"))?;
        let mut out: Vec<String> = rd
            .flatten()
            .filter_map(|e| e.file_name().to_str().map(String::from))
            .filter(|f| matches(name.as_bytes(), f.as_bytes()))
            .map(|f| if dir == "." && !pat.starts_with("./") { f } else { format!("{dir}/{f}") })
            .collect();
        out.sort();
        CACHE.lock().unwrap().get_or_insert_with(Default::default).insert(pat.to_string(), out.clone());
        Ok(out)
    }

    fn build_image(&self, layer: &Layer, s: &ImageSpec, t: f32) -> Result<Tex> {
        let (file, cell) = if s.is_flipbook() { self.flip_frame(s, layer, t)? } else { (s.path.clone(), None) };
        let src = self.source(&self.resolve(&file))?;
        let (sw, sh) = (src.width() as f32, src.height() as f32);
        // a sheet cell crops first (the layer's crop then applies inside the cell)
        let crop = match (cell, s.crop) {
            (Some(c), Some(k)) => Some([c[0] + k[0], c[1] + k[1], k[2], k[3]]),
            (Some(c), None) => Some(c),
            (None, k) => k,
        };
        let (mut img, mut origin, mut size) = match crop {
            Some([cx, cy, cw, ch]) => {
                // keep a few source px around the crop so edges filter like the inside
                let ex0 = (cx - MARGIN).max(0.0).floor();
                let ey0 = (cy - MARGIN).max(0.0).floor();
                let ex1 = (cx + cw + MARGIN).min(sw).ceil();
                let ey1 = (cy + ch + MARGIN).min(sh).ceil();
                let sub = image::imageops::crop_imm(&*src, ex0 as u32, ey0 as u32, (ex1 - ex0) as u32, (ey1 - ey0) as u32).to_image();
                (sub, [cx - ex0, cy - ey0], [cw, ch])
            }
            None => ((*src).clone(), [0.0, 0.0], [sw, sh]),
        };
        if !s.marks.is_empty() {
            // marks are in source px; the texture starts at the crop's corner
            let off = s.crop.map_or([0.0, 0.0], |c| [c[0] - origin[0], c[1] - origin[1]]);
            crate::marks::apply(&mut img, &s.marks, t, off, crate::marks::unit(layer));
        }
        if s.flip_x {
            image::imageops::flip_horizontal_in_place(&mut img);
            origin[0] = img.width() as f32 - origin[0] - size[0];
        }
        raster::adjust(&mut img, &s.adjust);
        if let Some(tile) = &s.tile {
            img = tile_image(&img, origin, size, tile, t);
            origin = [0.0, 0.0];
            size = tile.size;
        }
        Ok(Self::finish_t(layer, img, origin, size, t))
    }

    fn build_solid(layer: &Layer, s: &SolidSpec, t: f32) -> Tex {
        let (w, h) = (s.size[0].max(1.0).ceil() as u32, s.size[1].max(1.0).ceil() as u32);
        let mut pm = tiny_skia::Pixmap::new(w, h).unwrap();
        if let Some(path) = raster::rounded_rect_path(0.0, 0.0, w as f32, h as f32, s.radius) {
            match &s.fill {
                Some(f) => crate::shape::fill_path(&mut pm, &path, f, [0.0, 0.0], t),
                None => {
                    let mut p = tiny_skia::Paint::default();
                    p.set_color_rgba8(s.color[0], s.color[1], s.color[2], s.color[3]);
                    pm.fill_path(&path, &p, tiny_skia::FillRule::Winding, tiny_skia::Transform::identity(), None);
                }
            }
        }
        Self::finish_t(layer, raster::pixmap_to_image(&pm), [0.0, 0.0], s.size, t)
    }

    fn build_text(&self, layer: &Layer, s: &TextSpec, t: f32) -> Result<Tex> {
        let k = raster_k();
        if k == 1.0 {
            return crate::textfx::build(self, layer, s, t);
        }
        // lay the text out at the size it's shown (finish_t then skips its resize)
        let s2 = scale_text(&s.resolved(t), k);
        PRESCALED.with(|c| c.set(true));
        let r = crate::textfx::build(self, layer, &s2, t);
        PRESCALED.with(|c| c.set(false));
        r
    }

    /// A texture from the cache, or built now and cached under `key`.
    pub(crate) fn cached_or_build(&mut self, key: &str, build: impl FnOnce(&Assets) -> Result<Tex>) -> Result<Arc<Tex>> {
        self.tick += 1;
        if let Some((tex, used)) = self.texs.get_mut(key) {
            *used = self.tick;
            return Ok(tex.clone());
        }
        let tex = Arc::new(crate::prof::tex(|| key.split('|').take(2).collect::<Vec<_>>().join(" ").chars().take(60).collect(), || build(self))?);
        self.texs.insert(key.to_string(), (tex.clone(), self.tick));
        self.evict();
        Ok(tex)
    }

    /// Every file a scene needs, and the ones that are missing.
    pub fn missing(&self, scene: &crate::scene::Scene) -> Vec<String> {
        let mut out = vec![];
        for l in &scene.layers {
            let p = match &l.kind {
                LayerKind::Image(s) => Some(&s.path),
                LayerKind::Baked(s) => Some(&s.path),
                LayerKind::Audio(s) => Some(&s.path),
                LayerKind::Comp(s) => Some(&s.path),
                LayerKind::Text(s) => {
                    for f in std::iter::once(&s.font).chain(s.lines.iter().filter_map(|l| l.font.as_ref())) {
                        if let Err(e) = self.font(f) {
                            out.push(format!("{}: {e}", l.id));
                        }
                    }
                    None
                }
                LayerKind::Captions(c) => {
                    if let Err(e) = self.font(&c.font) {
                        out.push(format!("{}: {e}", l.id));
                    }
                    match &c.words {
                        crate::captions::CaptionWords::File(w) => Some(&w.path),
                        _ => scene.words.as_ref().map(|w| &w.path),
                    }
                }
                _ => None,
            };
            if let Some(p) = p {
                if !self.resolve(p).exists() {
                    let mut msg = format!("{}: missing {}", l.id, p);
                    if let LayerKind::Baked(BakedSpec { generator: Some(g), .. }) = &l.kind {
                        msg += &format!("\n    regenerate with: {g}");
                    }
                    out.push(msg);
                }
            }
        }
        out
    }
}

/// Repeat the picture (its `size` rect at `origin`) across the tile box.
fn tile_image(src: &RgbaImage, origin: [f32; 2], size: [f32; 2], tile: &crate::scene::Tile, t: f32) -> RgbaImage {
    use crate::scene::TileRepeat;
    let (w, h) = (tile.size[0].max(1.0).ceil() as u32, tile.size[1].max(1.0).ceil() as u32);
    let off = tile.offset.eval(t);
    let k = tile.scale.max(1e-3);
    let (cw, ch) = (size[0] * k, size[1] * k);
    let mut out = RgbaImage::new(w, h);
    let (sw, sh) = (src.width() as i64, src.height() as i64);
    for (x, y, p) in out.enumerate_pixels_mut() {
        let mut u = x as f32 + 0.5 - off[0];
        let mut v = y as f32 + 0.5 - off[1];
        match tile.repeat {
            TileRepeat::Both => {
                u = u.rem_euclid(cw);
                v = v.rem_euclid(ch);
            }
            TileRepeat::X => u = u.rem_euclid(cw),
            TileRepeat::Y => v = v.rem_euclid(ch),
        }
        if u < 0.0 || v < 0.0 || u >= cw || v >= ch {
            continue;
        }
        // nearest source px (tiles are usually pixel art; layer `sampling` handles the rest)
        let sx = ((origin[0] + u / k).floor() as i64).clamp(0, sw - 1);
        let sy = ((origin[1] + v / k).floor() as i64).clamp(0, sh - 1);
        *p = *src.get_pixel(sx as u32, sy as u32);
    }
    out
}

thread_local! {
    static RASTER_K: std::cell::Cell<f32> = const { std::cell::Cell::new(1.0) };
    static PRESCALED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Texture px per layer px for textures built now (1 normally).
pub fn raster_k() -> f32 {
    RASTER_K.with(|c| c.get())
}

/// Build textures inside `f` at k texture px per layer px.
pub fn with_raster_k<R>(k: f32, f: impl FnOnce() -> R) -> R {
    let old = RASTER_K.with(|c| c.replace(k));
    let r = f();
    RASTER_K.with(|c| c.set(old));
    r
}

/// The raster scale for a layer shown at `shown` output px per layer px:
/// text and stickered layers shown larger than 1:1 are rebuilt in 1/8 steps
/// (crisp glyphs, outlines measured at the size they're seen).
pub fn raster_bucket(layer: &Layer, shown: f32) -> f32 {
    let wants = matches!(layer.kind, LayerKind::Text(_)) || layer.sticker.is_some();
    if !wants || !(shown > 1.0 + 1e-3) || !matches!(layer.kind, LayerKind::Text(_) | LayerKind::Image(_) | LayerKind::Solid(_) | LayerKind::Shape(_)) {
        return 1.0;
    }
    ((shown * 8.0).ceil() / 8.0).min(6.0)
}

/// A text spec with every length times k.
fn scale_text(s: &TextSpec, k: f32) -> TextSpec {
    let mut s = s.clone();
    s.size = crate::anim::Track::constant(s.size_px() * k);
    for l in &mut s.lines {
        if let Some(z) = &mut l.size {
            *z *= k;
        }
    }
    if let Some(w) = &mut s.wrap {
        *w *= k;
    }
    if let Some(b) = &mut s.bx {
        b.pad = [b.pad[0] * k, b.pad[1] * k];
        b.radius *= k;
        b.outline_width *= k;
        if let Some(m) = &mut b.min_size {
            *m = [m[0] * k, m[1] * k];
        }
    }
    if let Some(st) = &mut s.stroke {
        st.width *= k;
    }
    if let Some(tl) = &mut s.tail {
        tl.to = [tl.to[0] * k, tl.to[1] * k];
        if let Some(w) = &mut tl.width {
            *w *= k;
        }
        if let Some(r) = &mut tl.root {
            *r = [r[0] * k, r[1] * k];
        }
    }
    s
}
