//! Project libraries for the editor's Insert panel: media shelves and part
//! folders from a `library.json` (found by walking up from the scene's folder
//! to the project root), and putting a media file into a scene the way the
//! panel does (backdrop, centered card, sprite near the selection, video,
//! sound effect, music bed).
//!
//! ```json
//! {"shelves": [{"name": "Backdrops", "icon": "mountains", "dir": "assets/backdrops", "kinds": ["image"], "insert": "fullframe"}],
//!  "parts": [{"name": "Reel parts", "dir": "scripts/cutout/parts"}],
//!  "components": [{"name": "Components", "dir": "scripts/cutout/components"}]}
//! ```
//!
//! Components (scenes with `params`, see `component`) live in
//! `scripts/cutout/components/` by convention: that folder is listed even
//! when library.json doesn't name it. They show with the parts and insert as
//! comp layers whose params stay editable.
//!
//! Without a library file every folder under `assets/` that holds media is
//! a shelf (or the scene's own folder when there is no `assets/`).

use crate::anim::{Track, Vec2};
use crate::scene::{Layer, Scene, Shadow, Sticker};
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "library.json";

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum MediaKind {
    Image,
    Video,
    Audio,
}

impl MediaKind {
    /// By file extension.
    pub fn of(path: &Path) -> Option<MediaKind> {
        let ext = path.extension()?.to_string_lossy().to_lowercase();
        Some(match ext.as_str() {
            "png" | "jpg" | "jpeg" => MediaKind::Image,
            "mp4" | "mov" | "webm" | "mkv" | "m4v" | "gif" => MediaKind::Video,
            "mp3" | "wav" | "m4a" | "aac" | "flac" | "ogg" | "opus" => MediaKind::Audio,
            _ => return None,
        })
    }
    pub fn label(&self) -> &'static str {
        match self {
            MediaKind::Image => "image",
            MediaKind::Video => "video",
            MediaKind::Audio => "audio",
        }
    }
}

/// What a click on a shelf item does.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum InsertMode {
    /// Cover the whole canvas (backdrops).
    Fullframe,
    /// Centered, about 60% of the canvas height (cards, documents).
    Fit,
    /// About 35% of the canvas height, next to the selection, with the kit's
    /// sticker outline and shadow when it has transparency (characters, props).
    Sprite,
    /// A sound effect at the playhead (scene `sounds`).
    Sound,
    /// The scene's music bed (`music`, or `audio` when the scene still uses it for music).
    Music,
}

impl InsertMode {
    pub fn label(&self) -> &'static str {
        match self {
            InsertMode::Fullframe => "full frame",
            InsertMode::Fit => "fit",
            InsertMode::Sprite => "sprite",
            InsertMode::Sound => "sound effect",
            InsertMode::Music => "music",
        }
    }
    /// The mode for a file of `kind` on a shelf that says `mode`: audio
    /// shelves can't make image layers and the other way round.
    pub fn for_kind(mode: Option<InsertMode>, kind: MediaKind) -> InsertMode {
        match (kind, mode) {
            (MediaKind::Audio, Some(m @ (InsertMode::Sound | InsertMode::Music))) => m,
            (MediaKind::Audio, _) => InsertMode::Sound,
            (_, Some(InsertMode::Sound | InsertMode::Music)) | (_, None) => {
                if kind == MediaKind::Video {
                    InsertMode::Fullframe
                } else {
                    InsertMode::Fit
                }
            }
            (_, Some(m)) => m,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Shelf {
    pub name: String,
    /// A Phosphor icon name ("mountains", "film-strip", "music-notes"…).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Folder, relative to the project root.
    pub dir: String,
    /// Which files show (empty: images, videos and audio).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kinds: Vec<MediaKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insert: Option<InsertMode>,
    /// Include subfolders.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recursive: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PartFolder {
    pub name: String,
    pub dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LibraryFile {
    #[serde(default)]
    pub shelves: Vec<Shelf>,
    #[serde(default)]
    pub parts: Vec<PartFolder>,
    /// Folders of components (listed with the parts).
    #[serde(default)]
    pub components: Vec<PartFolder>,
}

/// Where a project keeps its components.
pub const COMPONENTS_DIR: &str = "scripts/cutout/components";

/// Part folders plus component folders (and the standard components folder if it exists).
fn with_components(root: &Path, mut parts: Vec<PartFolder>, comps: Vec<PartFolder>) -> Vec<PartFolder> {
    for mut c in comps {
        c.icon.get_or_insert_with(|| "cube".into());
        if !parts.iter().any(|p| p.dir == c.dir) {
            parts.push(c);
        }
    }
    if let Some(dir) = crate::parts::builtin_dir() {
        parts.push(PartFolder { name: "Built in".into(), dir: dir.to_string_lossy().to_string(), icon: Some("package".into()) });
    }
    if root.join(COMPONENTS_DIR).is_dir() && !parts.iter().any(|p| p.dir.trim_end_matches('/') == COMPONENTS_DIR) {
        parts.push(PartFolder { name: "Components".into(), dir: COMPONENTS_DIR.into(), icon: Some("cube".into()) });
    }
    parts
}

#[derive(Clone, Debug)]
pub struct Library {
    /// The library.json this came from (None: the fallback shelves).
    pub file: Option<PathBuf>,
    pub root: PathBuf,
    pub shelves: Vec<Shelf>,
    pub parts: Vec<PartFolder>,
}

/// One file on a shelf.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaItem {
    /// Project-relative path, as scenes store it.
    pub rel: String,
    pub abs: PathBuf,
    pub kind: MediaKind,
    pub bytes: u64,
    /// The date in its name, else when it was last changed.
    pub date: crate::ingest::Stamp,
}

impl MediaItem {
    pub fn name(&self) -> String {
        self.abs.file_name().map_or(String::new(), |n| n.to_string_lossy().to_string())
    }
    pub fn stem(&self) -> String {
        self.abs.file_stem().map_or(String::new(), |n| n.to_string_lossy().to_string())
    }
}

/// "12 KB", "3.4 MB".
pub fn human_size(bytes: u64) -> String {
    let b = bytes as f64;
    if b < 1024.0 * 1024.0 {
        format!("{:.0} KB", (b / 1024.0).max(1.0))
    } else if b < 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} MB", b / 1024.0 / 1024.0)
    } else {
        format!("{:.2} GB", b / 1024.0 / 1024.0 / 1024.0)
    }
}

fn rel_of(root: &Path, p: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/")
}

impl Library {
    /// The nearest library.json from the scene's folder up to the project
    /// root, else the fallback shelves.
    pub fn find(scene_path: Option<&Path>, root: &Path) -> Library {
        if let Some(f) = Self::locate(scene_path, root) {
            match Self::load(&f, root) {
                Ok(l) => return l,
                Err(_) => {
                    let mut l = Self::fallback(root, scene_path.and_then(|p| p.parent()));
                    l.file = Some(f);
                    return l;
                }
            }
        }
        Self::fallback(root, scene_path.and_then(|p| p.parent()))
    }

    /// Path of the library.json that applies to a scene, if any.
    pub fn locate(scene_path: Option<&Path>, root: &Path) -> Option<PathBuf> {
        let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let start = scene_path.and_then(|p| std::fs::canonicalize(p).ok()).and_then(|p| p.parent().map(|d| d.to_path_buf())).unwrap_or_else(|| root.clone());
        let mut d = Some(start.as_path());
        while let Some(dir) = d {
            let f = dir.join(FILE_NAME);
            if f.is_file() && Self::looks_like_library(&f) {
                return Some(f);
            }
            if dir == root || !dir.starts_with(&root) {
                break;
            }
            d = dir.parent();
        }
        None
    }

    /// Other tools keep their own library.json files around (the reels repo's
    /// backdrop catalog): only ones with shelves or parts count.
    pub fn looks_like_library(f: &Path) -> bool {
        let Ok(s) = std::fs::read_to_string(f) else { return false };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) else { return false };
        v.get("shelves").is_some_and(|x| x.is_array()) || v.get("parts").is_some_and(|x| x.is_array()) || v.get("components").is_some_and(|x| x.is_array())
    }

    pub fn load(path: &Path, root: &Path) -> Result<Library> {
        let s = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let f: LibraryFile = serde_json::from_str(&s).with_context(|| format!("parsing {}", path.display()))?;
        Ok(Library { file: Some(path.to_path_buf()), root: root.to_path_buf(), shelves: f.shelves, parts: with_components(root, f.parts, f.components) })
    }

    /// A shelf per folder (under assets/, or the scene's folder) that directly
    /// holds media, guessing how to insert from the folder name and contents.
    pub fn fallback(root: &Path, scene_dir: Option<&Path>) -> Library {
        let base = if root.join("assets").is_dir() { root.join("assets") } else { scene_dir.map(|d| d.to_path_buf()).unwrap_or_else(|| root.to_path_buf()) };
        let mut dirs = vec![];
        collect_dirs(&base, 0, &mut dirs);
        dirs.sort();
        let mut shelves = vec![];
        for d in dirs {
            let mut kinds: Vec<MediaKind> = vec![];
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                if let Some(k) = MediaKind::of(&e.path()) {
                    if !kinds.contains(&k) {
                        kinds.push(k);
                    }
                }
            }
            if kinds.is_empty() {
                continue;
            }
            kinds.sort_by_key(|k| *k as u8);
            let rel = rel_of(root, &d);
            let low = rel.to_lowercase();
            let insert = if kinds == [MediaKind::Audio] {
                if low.contains("sfx") || low.contains("sound") { InsertMode::Sound } else { InsertMode::Music }
            } else if low.contains("backdrop") || low.contains("background") || low.contains("bg") {
                InsertMode::Fullframe
            } else if low.contains("character") || low.contains("prop") || low.contains("sprite") || low.contains("logo") {
                InsertMode::Sprite
            } else {
                InsertMode::Fit
            };
            let name = d.strip_prefix(&base).ok().filter(|p| !p.as_os_str().is_empty()).map_or(rel.clone(), |p| p.to_string_lossy().to_string());
            let icon = match insert {
                InsertMode::Fullframe => "mountains",
                InsertMode::Sprite => "user",
                InsertMode::Fit => if kinds.contains(&MediaKind::Video) { "film-strip" } else { "image" },
                InsertMode::Sound => "speaker-high",
                InsertMode::Music => "music-notes",
            };
            shelves.push(Shelf { name, icon: Some(icon.into()), dir: rel, kinds, insert: Some(insert), recursive: false });
        }
        Library { file: None, root: root.to_path_buf(), shelves, parts: with_components(root, vec![], vec![]) }
    }

    /// The files on a shelf, by name.
    pub fn items(&self, shelf: &Shelf) -> Vec<MediaItem> {
        let dir = self.root.join(&shelf.dir);
        let mut out = vec![];
        list_media(&self.root, &dir, shelf.recursive, &shelf.kinds, &mut out);
        out.sort_by(|a, b| a.rel.to_lowercase().cmp(&b.rel.to_lowercase()));
        out
    }

    /// Part files (*.json) in a part folder, by name.
    pub fn part_files(&self, f: &PartFolder) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(self.root.join(&f.dir))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "json") && p.is_file())
            .collect();
        v.sort();
        v
    }

    /// Where "Save selection as part" writes: the first part folder, else
    /// parts/ next to the library file, else parts/ next to the scene.
    pub fn save_dir(&self, scene_dir: Option<&Path>) -> PathBuf {
        if let Some(f) = self.parts.iter().find(|f| !Path::new(&f.dir).is_absolute()) {
            return self.root.join(&f.dir);
        }
        if let Some(f) = &self.file {
            return f.parent().unwrap_or(&self.root).join("parts");
        }
        scene_dir.unwrap_or(&self.root).join("parts")
    }
}

/// What an image setting can be set to: the files in `dir`, or every one under
/// assets/ when it names no folder. With `video`, videos too.
pub fn choices(root: &Path, dir: &str, video: bool) -> Vec<String> {
    let mut out = vec![];
    let kinds = if video { vec![MediaKind::Image, MediaKind::Video] } else { vec![MediaKind::Image] };
    list_media(root, &root.join(if dir.is_empty() { "assets" } else { dir }), dir.is_empty(), &kinds, &mut out);
    let mut v: Vec<String> = out.into_iter().map(|m| m.rel).collect();
    v.sort();
    v
}

fn collect_dirs(d: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 3 {
        return;
    }
    out.push(d.to_path_buf());
    let mut subs: Vec<PathBuf> = std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    subs.retain(|p| !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.') || n == "__pycache__"));
    for s in subs {
        collect_dirs(&s, depth + 1, out);
    }
}

fn list_media(root: &Path, dir: &Path, recursive: bool, kinds: &[MediaKind], out: &mut Vec<MediaItem>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')) {
            continue;
        }
        if p.is_dir() {
            if recursive {
                list_media(root, &p, true, kinds, out);
            }
            continue;
        }
        let Some(kind) = MediaKind::of(&p) else { continue };
        if !kinds.is_empty() && !kinds.contains(&kind) {
            continue;
        }
        let meta = e.metadata().ok();
        let bytes = meta.as_ref().map_or(0, |m| m.len());
        let date = crate::ingest::quick_date(&e.file_name().to_string_lossy(), meta.and_then(|m| m.modified().ok()));
        out.push(MediaItem { rel: rel_of(root, &p), abs: p, kind, bytes, date });
    }
}

// ---------------------------------------------------------------- inserting

/// Where an insert lands.
#[derive(Clone, Copy, Debug, Default)]
pub struct Placement {
    /// Scene time the new clip starts (the playhead).
    pub t: f32,
    /// New tracks go right above this one (the selection's); None: on top.
    pub above: Option<u32>,
    /// A canvas point to put sprites next to (the selection, or where the
    /// file was dropped).
    pub near: Option<Vec2>,
    /// Put the item exactly at `near` (a drop) rather than beside it.
    pub exact: bool,
}

/// What an insert added.
#[derive(Clone, Debug, PartialEq)]
pub enum Inserted {
    Layer(usize),
    Sound(usize),
    Music,
    Audio,
}

/// Open a free track right above `t` (shifting everything above it up).
pub fn open_track_above(scene: &mut Scene, t: u32) -> u32 {
    scene.normalize_tracks();
    for l in &mut scene.layers {
        if let Some(k) = l.track.as_mut() {
            if *k > t {
                *k += 1;
            }
        }
    }
    t + 1
}

/// A fresh track for a new clip: above `above`, else on top.
pub fn new_track(scene: &mut Scene, above: Option<u32>) -> u32 {
    match above {
        Some(a) if a < scene.track_count() => open_track_above(scene, a),
        _ => {
            scene.normalize_tracks();
            scene.track_count()
        }
    }
}

/// A layer id from a file stem or name: lowercase words joined by `_`.
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        }
    }
    let out = out.trim_end_matches('_').to_string();
    if out.is_empty() {
        "layer".into()
    } else {
        out
    }
}

fn round(v: f32, k: f32) -> f32 {
    (v * k).round() / k
}

/// Video size, duration and frame rate (ffprobe).
pub fn probe_video(path: &Path) -> Option<(f32, f32, f32, f32)> {
    let m = crate::probe::media(path).ok().filter(|m| m.w > 0)?;
    Some((m.w as f32, m.h as f32, m.duration as f32, m.fps.min(60.0)))
}

/// Scale for a w x h source shown with `mode` on the scene canvas.
pub fn mode_scale(scene: &Scene, mode: InsertMode, w: f32, h: f32) -> f32 {
    let (cw, ch) = (scene.width as f32, scene.height as f32);
    let s = match mode {
        InsertMode::Fullframe => (cw / w).max(ch / h),
        InsertMode::Fit => (0.6 * ch / h).min(0.9 * cw / w),
        _ => (0.35 * ch / h).min(0.6 * cw / w),
    };
    round(s, 1000.0)
}

/// Where a sprite goes: beside `near` (down and to the right, kept on the
/// canvas), or the canvas center.
fn sprite_spot(scene: &Scene, place: &Placement) -> Vec2 {
    let (cw, ch) = (scene.width as f32, scene.height as f32);
    match place.near {
        Some(p) if place.exact => [round(p[0], 1.0), round(p[1], 1.0)],
        Some(p) => [round((p[0] + 0.18 * cw).clamp(0.2 * cw, 0.8 * cw), 1.0), round((p[1] + 0.08 * ch).clamp(0.15 * ch, 0.75 * ch), 1.0)],
        None => [cw / 2.0, ch / 2.0],
    }
}

/// Add a media file to the scene. `rel` is project-relative (or absolute).
pub fn insert_media(scene: &mut Scene, root: &Path, rel: &str, mode: Option<InsertMode>, place: &Placement) -> Result<Inserted> {
    let abs = if Path::new(rel).is_absolute() { PathBuf::from(rel) } else { root.join(rel) };
    let kind = MediaKind::of(&abs).ok_or_else(|| anyhow!("{rel}: not an image, video or audio file"))?;
    if !abs.is_file() {
        bail!("{rel} not found");
    }
    let mode = InsertMode::for_kind(mode, kind);
    let t = place.t.clamp(0.0, scene.duration);
    let stem = abs.file_stem().map_or("media".into(), |s| s.to_string_lossy().to_string());
    match mode {
        InsertMode::Sound => {
            let s: crate::mix::Sound = serde_json::from_value(serde_json::json!({ "path": rel, "t": round(t, 1000.0), "gain_db": -15 }))?;
            scene.sounds.push(s);
            scene.sounds.sort_by(|a, b| a.t.total_cmp(&b.t));
            let i = scene.sounds.iter().position(|s| s.path == rel && (s.t - round(t, 1000.0)).abs() < 1e-4).unwrap_or(0);
            return Ok(Inserted::Sound(i));
        }
        InsertMode::Music => return Ok(set_music(scene, rel)),
        _ => {}
    }
    let (cw, ch) = (scene.width as f32, scene.height as f32);
    let mut layer: Layer;
    match kind {
        MediaKind::Image => {
            let (w, h) = crate::probe::image_size(&abs)?;
            let s = mode_scale(scene, mode, w as f32, h as f32);
            layer = serde_json::from_value(serde_json::json!({ "id": "x", "type": "image", "path": rel }))?;
            layer.transform.scale = Track::constant(s);
            layer.transform.position = Track::constant(if mode == InsertMode::Sprite { sprite_spot(scene, place) } else if place.exact && mode == InsertMode::Fit { sprite_spot(scene, place) } else { [cw / 2.0, ch / 2.0] });
            if mode != InsertMode::Fullframe {
                // only a cutout (something with see-through pixels) gets the sticker edge
                let cut = crate::probe::open_image(&abs).map(|i| i.color().has_alpha() && i.to_rgba8().pixels().any(|p| p[3] < 250)).unwrap_or(false);
                if cut {
                    layer.sticker = Some(Sticker { width: round(8.0 / s, 10.0), rough: round(3.0 / s, 10.0), ..Default::default() });
                }
                layer.shadow = Some(Shadow::default());
            }
        }
        MediaKind::Video => {
            let (w, h, dur, fps) = probe_video(&abs).ok_or_else(|| anyhow!("ffprobe could not read {rel}"))?;
            let s = mode_scale(scene, mode, w, h);
            layer = serde_json::from_value(serde_json::json!({ "id": "x", "type": "baked", "path": rel, "fps": round(fps, 1000.0) }))?;
            layer.transform.scale = Track::constant(s);
            layer.transform.position = Track::constant(if mode == InsertMode::Fullframe { [cw / 2.0, ch / 2.0] } else { sprite_spot(scene, &Placement { near: place.near.or(Some([cw / 2.0 - 0.18 * cw, ch / 2.0 - 0.08 * ch])), ..*place }) });
            if dur > 0.0 && (scene.fit_length || t + dur < scene.duration - 1e-3) {
                layer.t_out = Some(round(t + dur, 1000.0));
            }
            if crate::probe::media(&abs).is_ok_and(|m| m.has_audio) {
                layer.audio = Some(crate::mix::LayerAudio::default());
            }
            if mode == InsertMode::Sprite {
                layer.shadow = Some(Shadow::default());
            }
        }
        MediaKind::Audio => unreachable!(),
    }
    layer.id = scene.fresh_id(&slug(&stem));
    layer.t_in = round(t, 1000.0);
    layer.track = Some(new_track(scene, place.above));
    if scene.fit_length && layer.t_out.is_none() {
        layer.t_out = Some(round(t + crate::cut::PHOTO_SECS, 1000.0));
    }
    scene.layers.push(layer);
    crate::cut::settle(scene);
    Ok(Inserted::Layer(scene.layers.len() - 1))
}

/// Make `rel` the scene's music: replaces `music`'s file (keeping its mix
/// settings); a scene that plays its music through the old `audio` field
/// (no mixer, the same folder) gets that swapped instead.
pub fn set_music(scene: &mut Scene, rel: &str) -> Inserted {
    if let Some(m) = &mut scene.music {
        m.path = rel.to_string();
        return Inserted::Music;
    }
    let dir = |p: &str| p.rsplit_once('/').map_or(String::new(), |d| d.0.to_string());
    let mixed = crate::mix::uses_mix(scene);
    if let Some(a) = &mut scene.audio {
        if !mixed && dir(&a.path) == dir(rel) {
            a.path = rel.to_string();
            a.offset = 0.0;
            return Inserted::Audio;
        }
    }
    let mut m: crate::mix::Music = serde_json::from_value(serde_json::json!({ "path": rel })).expect("music defaults");
    m.duck = Some(crate::mix::Duck::default());
    scene.music = Some(m);
    Inserted::Music
}

/// The scene's music file (music, else audio).
pub fn music_path(scene: &Scene) -> Option<&str> {
    scene.music.as_ref().map(|m| m.path.as_str()).or(scene.audio.as_ref().map(|a| a.path.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene() -> Scene {
        serde_json::from_str(r#"{"duration": 6, "layers": [{"id": "a", "type": "solid", "color": [0,0,0,255], "size": [10,10]}, {"id": "b", "type": "solid", "color": [0,0,0,255], "size": [10,10]}]}"#).unwrap()
    }

    #[test]
    fn slugs_and_modes() {
        assert_eq!(slug("Morris Strawberry-Thief"), "morris_strawberry_thief");
        assert_eq!(slug("--"), "layer");
        assert_eq!(InsertMode::for_kind(Some(InsertMode::Music), MediaKind::Image), InsertMode::Fit);
        assert_eq!(InsertMode::for_kind(Some(InsertMode::Sprite), MediaKind::Audio), InsertMode::Sound);
        assert_eq!(MediaKind::of(Path::new("x/a.JPG")), Some(MediaKind::Image));
        assert_eq!(human_size(3 * 1024 * 1024 / 2), "1.5 MB");
    }

    #[test]
    fn inserts_images_on_new_tracks() {
        let dir = std::env::temp_dir().join(format!("cutout_lib_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("assets/bg")).unwrap();
        let img = image::RgbaImage::from_pixel(200, 100, image::Rgba([10, 20, 30, 255]));
        img.save(dir.join("assets/bg/wide one.png")).unwrap();
        let mut s = scene();
        let r = insert_media(&mut s, &dir, "assets/bg/wide one.png", Some(InsertMode::Fullframe), &Placement { t: 1.5, above: Some(0), ..Default::default() }).unwrap();
        assert_eq!(r, Inserted::Layer(2));
        let l = &s.layers[2];
        assert_eq!(l.id, "wide_one");
        assert_eq!(l.t_in, 1.5);
        // covers 1080 x 1920 from 200 x 100: height wins
        assert!((l.transform.scale.eval(0.0) - 19.2).abs() < 1e-3);
        // right above track 0: b moved up
        assert_eq!(l.track, Some(1));
        assert_eq!(s.layers[1].track, Some(2));
        let r = insert_media(&mut s, &dir, "assets/bg/wide one.png", Some(InsertMode::Sprite), &Placement { t: 0.0, above: None, near: Some([100.0, 100.0]), exact: false }).unwrap();
        let Inserted::Layer(i) = r else { panic!() };
        assert_eq!(s.layers[i].id, "wide_one_2");
        assert_eq!(s.layers[i].track, Some(3));
        assert!(s.layers[i].sticker.is_none(), "opaque images get no sticker edge");
        // fallback shelves find the folder
        let lib = Library::fallback(&dir, None);
        let sh = lib.shelves.iter().find(|s| s.dir == "assets/bg").expect("shelf");
        assert_eq!(sh.insert, Some(InsertMode::Fullframe));
        assert_eq!(lib.items(sh).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn music_and_sounds() {
        let mut s = scene();
        s.audio = Some(crate::scene::AudioRef { path: "assets/audio/a.mp3".into(), offset: 2.0 });
        assert_eq!(set_music(&mut s, "assets/audio/b.mp3"), Inserted::Audio);
        assert_eq!(s.audio.as_ref().unwrap().path, "assets/audio/b.mp3");
        s.audio = Some(crate::scene::AudioRef { path: "takes/x/voice.wav".into(), offset: 0.0 });
        assert_eq!(set_music(&mut s, "assets/audio/b.mp3"), Inserted::Music);
        assert_eq!(s.music.as_ref().unwrap().path, "assets/audio/b.mp3");
        assert!(s.music.as_ref().unwrap().duck.is_some());
        assert_eq!(music_path(&s), Some("assets/audio/b.mp3"));
    }
}
