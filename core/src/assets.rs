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
        !self.pending.lock().unwrap().is_empty() || !self.extracting.lock().unwrap().is_empty()
    }

    /// Take finished background builds into the cache. True when anything new
    /// arrived since the last call (the frame should be drawn again).
    pub fn collect(&mut self) -> bool {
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
        rayon::spawn(move || {
            let r = w.build(&layer, t).map_err(|e| format!("layer \"{}\": {e:#}", layer.id));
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
        let sub = |s: &str| match &val {
            Some(v) => s.replace("{value}", v),
            None => s.to_string(),
        };
        (sub(&spec.text), spec.lines.iter().map(|l| sub(&l.text)).collect())
    }

    fn shadow_sigma(layer: &Layer) -> Option<f32> {
        let sh = layer.shadow.as_ref()?;
        let mut max_scale = layer.transform.scale.keys.iter().map(|k| k.v.abs()).fold(0.05f32, f32::max);
        if let Some(xy) = &layer.transform.scale_xy {
            max_scale *= xy.keys.iter().map(|k| k.v[0].abs().max(k.v[1].abs())).fold(0.05f32, f32::max);
        }
        Some((sh.blur / max_scale).clamp(0.0, 40.0))
    }

    /// Glow blur in layer px.
    fn glow_sigma(layer: &Layer) -> Option<f32> {
        layer.glow.as_ref().map(|g| g.radius.clamp(0.0, 200.0))
    }

    /// Which baked frame shows at time t.
    pub fn baked_frame(spec: &BakedSpec, layer: &Layer, t: f32, n: usize) -> usize {
        let local = (t - layer.t_in + spec.start).max(0.0);
        let i = (local * spec.fps + 1e-4).floor() as usize;
        if spec.looped {
            i % n
        } else {
            i.min(n - 1)
        }
    }

    /// The texture key a layer shows at time t (cheap; no pixel work).
    pub fn key_for(&self, layer: &Layer, t: f32) -> Result<String> {
        let mut style = serde_json::to_string(&(&layer.sticker, Self::shadow_sigma(layer).map(|s| (s * 100.0).round() as i32)))?;
        if let Some(g) = Self::glow_sigma(layer) {
            style += &format!("|glow{}", (g * 100.0).round() as i32);
        }
        Ok(match &layer.kind {
            LayerKind::Image(s) if !s.marks.is_empty() => {
                let unit = (crate::marks::unit(layer) * 100.0).round() as i32;
                format!("img|{}|{style}|mk{unit}", serde_json::to_string(&crate::marks::spec_at(s, t))?)
            }
            LayerKind::Image(s) => format!("img|{}|{style}", serde_json::to_string(s)?),
            LayerKind::Solid(s) => format!("solid|{}|{style}", serde_json::to_string(s)?),
            LayerKind::Text(s) => {
                let (a, b) = Self::text_at(s, t);
                let mut s2 = s.clone();
                s2.value = None;
                format!("text|{}|{a:?}|{b:?}|{style}", serde_json::to_string(&s2)?)
            }
            LayerKind::Baked(s) => {
                let seq = self.sequence(&self.resolve(&s.path), s.fps)?;
                let i = Self::baked_frame(s, layer, t, seq.len());
                format!("baked|{}|{}|{style}", seq[i].display(), i)
            }
            LayerKind::Shape(s) => format!("shape|{}|{style}", serde_json::to_string(&s.at(t))?),
        })
    }

    /// The texture a layer shows at time t, building it if needed. In
    /// background mode an image whose texture isn't ready yet shows its
    /// previous texture (or nothing, the first time): Ok(None).
    pub fn layer_tex(&mut self, layer: &Layer, t: f32) -> Result<Option<(String, Arc<Tex>)>> {
        let key = match self.key_for(layer, t) {
            Ok(k) => k,
            Err(e) if e.downcast_ref::<Pending>().is_some() => return Ok(self.stale.get(&layer.id).cloned()),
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
            return Ok(self.stale.get(&layer.id).cloned());
        }
        let tex = Arc::new(self.build(layer, t).with_context(|| format!("layer \"{}\"", layer.id))?);
        self.texs.insert(key.clone(), (tex.clone(), self.tick));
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
            for l in scene.layers.iter().filter(|l| l.visible_at(t)) {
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

    fn pad_for(layer: &Layer) -> u32 {
        let mut p = 2.0;
        if let Some(s) = &layer.sticker {
            p += s.width + s.rough + 4.0;
        }
        if let Some(sig) = Self::shadow_sigma(layer) {
            p += (sig * 3.0).ceil() + 1.0;
        }
        if let Some(sig) = Self::glow_sigma(layer) {
            p += (sig * 3.0).ceil() + 1.0;
        }
        p.ceil() as u32
    }

    fn finish(layer: &Layer, mut img: RgbaImage, origin: [f32; 2], size: [f32; 2]) -> Tex {
        let p = Self::pad_for(layer);
        img = raster::pad(&img, p);
        if let Some(s) = &layer.sticker {
            raster::sticker(&mut img, s);
        }
        raster::make_tex_glow(&img, [origin[0] + p as f32, origin[1] + p as f32], size, Self::shadow_sigma(layer), Self::glow_sigma(layer))
    }

    fn build(&self, layer: &Layer, t: f32) -> Result<Tex> {
        match &layer.kind {
            LayerKind::Image(s) => self.build_image(layer, s, t),
            LayerKind::Solid(s) => Ok(Self::build_solid(layer, s)),
            LayerKind::Text(s) => self.build_text(layer, s, t),
            LayerKind::Baked(s) => {
                let seq = self.sequence(&self.resolve(&s.path), s.fps)?;
                let i = Self::baked_frame(s, layer, t, seq.len());
                let img = self.source(&seq[i])?;
                let size = [img.width() as f32, img.height() as f32];
                Ok(Self::finish(layer, (*img).clone(), [0.0, 0.0], size))
            }
            LayerKind::Shape(s) => {
                let (img, origin) = crate::shape::rasterize(&s.at(t)).ok_or_else(|| anyhow!("shape too large"))?;
                Ok(Self::finish(layer, img, origin, s.box_size()))
            }
        }
    }

    fn build_image(&self, layer: &Layer, s: &ImageSpec, t: f32) -> Result<Tex> {
        let src = self.source(&self.resolve(&s.path))?;
        let (sw, sh) = (src.width() as f32, src.height() as f32);
        let (mut img, mut origin, size) = match s.crop {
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
        Ok(Self::finish(layer, img, origin, size))
    }

    fn build_solid(layer: &Layer, s: &SolidSpec) -> Tex {
        let (w, h) = (s.size[0].max(1.0).ceil() as u32, s.size[1].max(1.0).ceil() as u32);
        let mut pm = tiny_skia::Pixmap::new(w, h).unwrap();
        if let Some(path) = raster::rounded_rect_path(0.0, 0.0, w as f32, h as f32, s.radius) {
            match &s.fill {
                Some(f) => crate::shape::fill_path(&mut pm, &path, f, [0.0, 0.0]),
                None => {
                    let mut p = tiny_skia::Paint::default();
                    p.set_color_rgba8(s.color[0], s.color[1], s.color[2], s.color[3]);
                    pm.fill_path(&path, &p, tiny_skia::FillRule::Winding, tiny_skia::Transform::identity(), None);
                }
            }
        }
        Self::finish(layer, raster::pixmap_to_image(&pm), [0.0, 0.0], s.size)
    }

    fn build_text(&self, layer: &Layer, s: &TextSpec, t: f32) -> Result<Tex> {
        let (text, lines_text) = Self::text_at(s, t);
        struct L {
            text: String,
            font: ab_glyph::FontArc,
            size: f32,
            color: crate::scene::Rgba,
        }
        let mut lines = vec![];
        if s.lines.is_empty() {
            let f = self.font(&s.font)?;
            for ln in text.split('\n') {
                lines.push(L { text: ln.to_string(), font: f.clone(), size: s.size, color: s.color });
            }
        } else {
            for (l, txt) in s.lines.iter().zip(lines_text) {
                let f = self.font(l.font.as_deref().unwrap_or(&s.font))?;
                lines.push(L { text: txt, font: f, size: l.size.unwrap_or(s.size), color: l.color.unwrap_or(s.color) });
            }
        }
        use ab_glyph::{Font, ScaleFont};
        let mut tw: f32 = 0.0;
        let mut th = 0.0;
        let mut baselines = vec![];
        for (i, l) in lines.iter().enumerate() {
            tw = tw.max(raster::text_width(&l.font, l.size, &l.text));
            let sf = l.font.as_scaled(raster::px_scale(&l.font, l.size));
            let adv = if i == 0 { 0.0 } else { l.size * s.line_height };
            th += adv;
            baselines.push(th + sf.ascent());
            if i == lines.len() - 1 {
                th += sf.ascent() - sf.descent();
            }
        }
        // the box's lines are measured from the first line's top
        let (pad, minsz) = match &s.bx {
            Some(b) => (b.pad, b.min_size.unwrap_or([0.0, 0.0])),
            None => ([4.0, 2.0], [0.0, 0.0]),
        };
        let w = (tw + 2.0 * pad[0]).max(minsz[0]).ceil();
        let h = (th + 2.0 * pad[1]).max(minsz[1]).ceil();
        let mut pm = tiny_skia::Pixmap::new(w as u32, h as u32).ok_or_else(|| anyhow!("empty text"))?;
        if let Some(b) = &s.bx {
            raster::draw_box(&mut pm, b, 0.0, 0.0, w, h, (text.len() as u32).wrapping_mul(2654435761));
        }
        // vertically centre the text block when min_size makes the box taller
        let y0 = if s.bx.as_ref().and_then(|b| b.min_size).is_some() { pad[1] } else { (h - th) / 2.0 };
        for (l, b) in lines.iter().zip(baselines) {
            raster::draw_text(&mut pm, &l.font, l.size, l.color, pad[0], y0 + b, &l.text);
        }
        Ok(Self::finish(layer, raster::pixmap_to_image(&pm), [0.0, 0.0], [w, h]))
    }

    /// Every file a scene needs, and the ones that are missing.
    pub fn missing(&self, scene: &crate::scene::Scene) -> Vec<String> {
        let mut out = vec![];
        for l in &scene.layers {
            let p = match &l.kind {
                LayerKind::Image(s) => Some(&s.path),
                LayerKind::Baked(s) => Some(&s.path),
                LayerKind::Text(s) => {
                    for f in std::iter::once(&s.font).chain(s.lines.iter().filter_map(|l| l.font.as_ref())) {
                        if let Err(e) = self.font(f) {
                            out.push(format!("{}: {e}", l.id));
                        }
                    }
                    None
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
