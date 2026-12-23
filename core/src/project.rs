//! Projects and workspaces under an editing folder (~/Documents/Editing).
//!
//! A PROJECT is a folder holding a timeline named after it (`coinrun/coinrun.json`)
//! or a `project.json` manifest that names one, plus optionally `cover.json`
//! (the cover, a one-frame scene), `inserts/` and its own `assets/`.
//! A WORKSPACE is a folder whose projects share a library: it has a
//! `library.json` (at its top or in `scripts/cutout/`, as the reels repo keeps
//! it) or `assets/` + `scripts/`. A project that has its own `assets/` and
//! `library.json` is standalone: it is its own asset root (see
//! `scene::find_root`) and its library wins over any around it.
//!
//! ```json
//! {"name": "Day in Philly", "timeline": "day_in_philly.json", "cover": "cover.json", "created": "2026-12-14"}
//! ```
//!
//! The manifest is written when a project is made here; older projects (the
//! reels) are recognised without one.

use crate::scene::{Layer, LayerKind, Scene};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub const MANIFEST: &str = "project.json";
pub const COVER: &str = "cover.json";
/// Where reels-style workspaces keep their projects: a top-level projects/ folder.
pub const PROJECTS_DIR: &str = "projects";
/// The older place for them, still read when a workspace has no projects/.
pub const SCENES_DIR: &str = "scripts/cutout/scenes";

/// The folder a workspace keeps its projects in, if it has one: projects/, else
/// scripts/cutout/scenes/.
pub fn scenes_dir(ws: &Path) -> Option<PathBuf> {
    [ws.join(PROJECTS_DIR), ws.join(SCENES_DIR)].into_iter().find(|d| d.is_dir())
}
/// Thumbnail cache, under the project's asset root.
pub const THUMB_DIR: &str = "renders/cache/covers";
/// Thumbnail size (long side, px) the project browser asks for.
pub const THUMB_PX: u32 = 480;

/// Folders the scan never enters.
const SKIP: &[&str] = &["renders", "node_modules", "takes", "assets", "inserts", "parts", "components", "bake", "cache", "target", "autosave"];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Manifest {
    pub name: String,
    /// Timeline file, relative to the project folder.
    pub timeline: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
    /// YYYY-MM-DD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    pub dir: PathBuf,
    pub name: String,
    pub timeline: PathBuf,
    /// cover.json (where it is, or would be).
    pub cover: PathBuf,
    pub has_manifest: bool,
    pub width: u32,
    pub height: u32,
    pub fps: f32,
    pub duration: f32,
    /// Latest change to the timeline or cover.
    pub modified: SystemTime,
    /// The folder the project's scene paths are relative to.
    pub root: PathBuf,
}

/// Just the scene header (the layers are skipped, not built).
#[derive(Deserialize)]
struct Head {
    #[serde(default = "d_w")]
    width: u32,
    #[serde(default = "d_h")]
    height: u32,
    #[serde(default = "d_fps")]
    fps: f32,
    #[serde(default)]
    duration: f32,
    #[allow(dead_code)]
    layers: serde::de::IgnoredAny,
}
fn d_w() -> u32 {
    1080
}
fn d_h() -> u32 {
    1920
}
fn d_fps() -> f32 {
    30.0
}

fn head(p: &Path) -> Option<Head> {
    let s = std::fs::read(p).ok()?;
    serde_json::from_slice(&s).ok()
}

fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

fn dir_name(d: &Path) -> String {
    d.file_name().map_or(String::new(), |n| n.to_string_lossy().to_string())
}

/// "coin_run" -> "Coin run"; names with capitals are left alone.
pub fn display_name(slug: &str) -> String {
    let s = slug.replace(['_', '-'], " ");
    if s.chars().any(|c| c.is_uppercase()) {
        return s;
    }
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + c.as_str())
}

impl Project {
    /// The project in `dir`, if it is one.
    pub fn at(dir: &Path) -> Option<Project> {
        let mf = dir.join(MANIFEST);
        let man: Option<Manifest> = std::fs::read_to_string(&mf).ok().and_then(|s| serde_json::from_str(&s).ok());
        let (name, timeline, cover) = match &man {
            Some(m) => (m.name.clone(), dir.join(&m.timeline), dir.join(m.cover.as_deref().unwrap_or(COVER))),
            None => {
                let n = dir_name(dir);
                (display_name(&n), dir.join(format!("{n}.json")), dir.join(COVER))
            }
        };
        let h = head(&timeline)?;
        let modified = [mtime(&timeline), mtime(&cover)].into_iter().flatten().max().unwrap_or(SystemTime::UNIX_EPOCH);
        Some(Project {
            dir: dir.to_path_buf(),
            name,
            timeline,
            cover,
            has_manifest: man.is_some(),
            width: h.width,
            height: h.height,
            fps: h.fps,
            duration: h.duration,
            modified,
            root: crate::scene::find_root(dir),
        })
    }

    /// The project a path belongs to: its folder, its timeline, its cover.json
    /// or anything else directly inside it.
    pub fn of(path: &Path) -> Option<Project> {
        if path.is_dir() {
            return Project::at(path);
        }
        Project::at(path.parent()?)
    }

    pub fn has_cover(&self) -> bool {
        self.cover.is_file()
    }

    pub fn slug(&self) -> String {
        dir_name(&self.dir)
    }

    /// Own assets and library: not part of a workspace's.
    pub fn standalone(&self) -> bool {
        self.root == std::fs::canonicalize(&self.dir).unwrap_or_else(|_| self.dir.clone())
    }

    /// Where `Export cover…` writes: next to the video export.
    pub fn cover_export_path(&self) -> PathBuf {
        let stem = self.timeline.file_stem().map_or("cover".into(), |s| s.to_string_lossy().to_string());
        self.root.join("renders/cutout").join(format!("{stem}_cover.png"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupKind {
    /// Shares a library (the reels).
    Workspace,
    /// Just a folder of standalone projects (vlogs).
    Folder,
}

/// A section of the project browser.
#[derive(Clone, Debug, PartialEq)]
pub struct Workspace {
    pub dir: PathBuf,
    pub name: String,
    pub kind: GroupKind,
    pub library: Option<PathBuf>,
    /// Newest first.
    pub projects: Vec<Project>,
}

impl Workspace {
    /// Where "New project…" puts a project: projects/ (or the older
    /// scripts/cutout/scenes/) when the workspace has one, else the workspace folder.
    pub fn projects_dir(&self) -> PathBuf {
        scenes_dir(&self.dir).unwrap_or_else(|| self.dir.clone())
    }
}

/// The library.json a workspace folder has (top level or scripts/cutout/).
pub fn workspace_library(dir: &Path) -> Option<PathBuf> {
    [dir.join(crate::library::FILE_NAME), dir.join("scripts/cutout").join(crate::library::FILE_NAME)]
        .into_iter()
        .find(|f| f.is_file() && crate::library::Library::looks_like_library(f))
}

/// A folder whose projects share assets and a library.
pub fn is_workspace(dir: &Path) -> bool {
    // scripts/cutout/library.json belongs to the folder two up
    if dir.ends_with("scripts/cutout") {
        return false;
    }
    workspace_library(dir).is_some() || (dir.join("assets").is_dir() && dir.join("scripts").is_dir())
}

/// Every project under `root` (a few levels down), grouped by the
/// workspace it belongs to, or by its folder.
pub fn scan(root: &Path) -> Vec<Workspace> {
    scan_depth(root, 6)
}

pub fn scan_depth(root: &Path, max_depth: usize) -> Vec<Workspace> {
    let mut projects = vec![];
    let mut budget = 20_000usize;
    walk(root, 0, max_depth, &mut budget, &mut projects);
    let mut groups: Vec<Workspace> = vec![];
    for p in projects {
        // the nearest workspace above the project (inside the editing root)
        let mut ws = None;
        let mut d = p.dir.parent();
        while let Some(dir) = d {
            if !dir.starts_with(root) {
                break;
            }
            if is_workspace(dir) {
                ws = Some(dir.to_path_buf());
                break;
            }
            d = dir.parent();
        }
        let (dir, kind) = match ws {
            Some(w) => (w, GroupKind::Workspace),
            None => (p.dir.parent().unwrap_or(root).to_path_buf(), GroupKind::Folder),
        };
        match groups.iter_mut().find(|g| g.dir == dir) {
            Some(g) => g.projects.push(p),
            None => {
                let name = match dir.strip_prefix(root) {
                    Ok(r) if !r.as_os_str().is_empty() => r.to_string_lossy().to_string(),
                    _ => dir_name(&dir),
                };
                let library = if kind == GroupKind::Workspace { workspace_library(&dir) } else { None };
                groups.push(Workspace { dir, name, kind, library, projects: vec![p] });
            }
        }
    }
    for g in &mut groups {
        g.projects.sort_by(|a, b| b.modified.cmp(&a.modified).then(a.name.cmp(&b.name)));
    }
    groups.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    groups
}

fn walk(dir: &Path, depth: usize, max: usize, budget: &mut usize, out: &mut Vec<Project>) {
    if *budget == 0 {
        return;
    }
    *budget -= 1;
    if let Some(p) = Project::at(dir) {
        out.push(p);
        return;
    }
    if depth >= max {
        return;
    }
    let mut subs: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .filter(|p| {
            let n = dir_name(p);
            !n.starts_with('.') && !SKIP.contains(&n.as_str())
        })
        .collect();
    subs.sort();
    for s in subs {
        walk(&s, depth + 1, max, budget, out);
    }
}

// ------------------------------------------------------------ new projects

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Template {
    /// 1080 x 1920: Reels, Shorts, TikTok.
    Vertical,
    /// 1920 x 1080: YouTube, vlogs.
    Horizontal,
    /// 1080 x 1080.
    Square,
    /// Any size.
    Custom(u32, u32),
}

impl Template {
    pub const ALL: [Template; 3] = [Template::Vertical, Template::Horizontal, Template::Square];
    pub fn size(self) -> (u32, u32) {
        match self {
            Template::Vertical => (1080, 1920),
            Template::Horizontal => (1920, 1080),
            Template::Square => (1080, 1080),
            Template::Custom(w, h) => (w, h),
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Template::Vertical => "Vertical reel  1080×1920",
            Template::Horizontal => "Horizontal video  1920×1080",
            Template::Square => "Square  1080×1080",
            Template::Custom(..) => "Custom size",
        }
    }
}

/// A folder name from a title: "Day in Philly!" -> "day_in_philly".
pub fn slug(name: &str) -> String {
    let s = crate::library::slug(name);
    if s == "layer" { "untitled".into() } else { s }
}

/// Today as YYYY-MM-DD (UTC).
pub fn today() -> String {
    let secs = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let (y, m, d) = civil(secs.div_euclid(86_400));
    format!("{y:04}-{m:02}-{d:02}")
}

/// Days since 1970-01-01 to a calendar date (Howard Hinnant's algorithm).
fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + (m <= 2) as i64, m, d)
}

/// An empty timeline: a paper-colored backdrop and captions on the scene's words.
pub fn timeline_template(t: Template, words_rel: &str) -> Scene {
    let (w, h) = t.size();
    let cap_y = if h > w { h as f32 * 0.823 } else { h as f32 * 0.85 };
    let v = json!({
        "version": 1, "width": w, "height": h, "fps": 30, "duration": 10,
        "background": [0, 0, 0, 255],
        "words": {"path": words_rel},
        "layers": [
            {"id": "paper", "type": "solid", "color": [226, 218, 200, 255], "size": [w, h], "transform": {"position": [w as f32 / 2.0, h as f32 / 2.0]}, "out": 10, "track": 0},
            {"id": "captions", "type": "captions", "words": "scene", "out": 10, "transform": {"position": [w as f32 / 2.0, cap_y]}, "track": 1, "group": "captions"}
        ]
    });
    serde_json::from_value(v).expect("timeline template")
}

/// An empty timeline that grows with what's put on it.
pub fn blank_timeline(w: u32, h: u32, fps: f32) -> Scene {
    serde_json::from_value(json!({"version": 1, "width": w, "height": h, "fps": fps, "duration": 5, "fit_length": true, "background": [0, 0, 0, 255], "layers": []})).expect("blank timeline")
}

/// A cover to start from: dark backdrop, the title big in the lower third
/// (above the Reels caption and inside the profile grid's 3:4 crop).
pub fn cover_template(width: u32, height: u32, fps: f32, title: &str) -> Scene {
    let (w, h) = (width as f32, height as f32);
    let size = (w * 0.14).round();
    let v = json!({
        "version": 1, "width": width, "height": height, "fps": fps, "duration": (1.0 / fps.max(1.0) * 10000.0).round() / 10000.0,
        "background": [0, 0, 0, 255],
        "effects": {"grain": 0.3},
        "notes": "Cover: one frame. Edit it in the editor's Cover tab; `cutout cover` writes the PNG.",
        "layers": [
            {"id": "backdrop", "type": "solid", "color": [34, 30, 28, 255], "size": [width, height], "transform": {"position": [w / 2.0, h / 2.0]}},
            {"id": "title", "type": "text", "font": "serif", "size": size, "color": [252, 246, 232, 255], "text": title.to_uppercase(), "wrap": (w * 0.84).round(),
             "transform": {"position": [w / 2.0, h * 0.72]},
             "shadow": {"dx": -4, "dy": -1, "alpha": 0.9, "blur": 12, "color": [0, 0, 0]}}
        ]
    });
    serde_json::from_value(v).expect("cover template")
}

fn write_new(p: &Path, s: &str) -> Result<()> {
    if p.exists() {
        bail!("{} already exists", p.display());
    }
    std::fs::write(p, s).with_context(|| format!("writing {}", p.display()))
}

fn write_project(dir: &Path, name: &str, t: Template, words_rel: &str, blank: bool) -> Result<Project> {
    let slug = dir_name(dir);
    let tl = if blank {
        let (w, h) = t.size();
        let mut s = blank_timeline(w, h, 30.0);
        s.words = Some(serde_json::from_value(json!({"path": words_rel}))?);
        s
    } else {
        timeline_template(t, words_rel)
    };
    tl.save(&dir.join(format!("{slug}.json")))?;
    let (w, h) = t.size();
    cover_template(w, h, 30.0, name).save(&dir.join(COVER))?;
    let m = Manifest { name: name.to_string(), timeline: format!("{slug}.json"), cover: Some(COVER.into()), created: Some(today()) };
    write_new(&dir.join(MANIFEST), &serde_json::to_string_pretty(&m)?)?;
    Project::at(dir).context("the new project didn't read back")
}

/// A project in a workspace that shares its library (reels-style:
/// scripts/cutout/scenes/<slug>/ with <slug>.json, <slug>_words.json,
/// cover.json and inserts/).
pub fn new_project(ws: &Path, name: &str, t: Template) -> Result<Project> {
    let s = slug(name);
    let parent = scenes_dir(ws).unwrap_or_else(|| ws.to_path_buf());
    let dir = parent.join(&s);
    if dir.exists() {
        bail!("{} already exists", dir.display());
    }
    std::fs::create_dir_all(dir.join("inserts"))?;
    let words = dir.join(format!("{s}_words.json"));
    write_new(&words, "[]\n")?;
    let root = crate::scene::find_root(&dir);
    let words_rel = words.strip_prefix(&root).unwrap_or(&words).to_string_lossy().replace('\\', "/");
    write_project(&dir, name, t, &words_rel, false)
}

/// Shelves a standalone project starts with (all under its own assets/).
pub fn standalone_library() -> Value {
    json!({
        "shelves": [
            {"name": "Footage", "icon": "film-strip", "dir": "assets/footage", "kinds": ["video"], "insert": "fit"},
            {"name": "Images", "icon": "image", "dir": "assets/images", "kinds": ["image"], "insert": "fit"},
            {"name": "Backdrops", "icon": "mountains", "dir": "assets/backdrops", "kinds": ["image"], "insert": "fullframe"},
            {"name": "Sound effects", "icon": "speaker-high", "dir": "assets/sfx", "kinds": ["audio"], "insert": "sound"},
            {"name": "Music", "icon": "music-notes", "dir": "assets/music", "kinds": ["audio"], "insert": "music"}
        ],
        "parts": [{"name": "Parts", "dir": "parts"}]
    })
}

/// A self-contained project: its own assets/, library.json, timeline and cover.
pub fn new_standalone(parent: &Path, name: &str, t: Template) -> Result<Project> {
    let s = slug(name);
    let dir = parent.join(&s);
    if dir.exists() {
        bail!("{} already exists", dir.display());
    }
    for sub in ["assets/footage", "assets/images", "assets/backdrops", "assets/sfx", "assets/music", "parts"] {
        std::fs::create_dir_all(dir.join(sub))?;
    }
    write_new(&dir.join(crate::library::FILE_NAME), &serde_json::to_string_pretty(&standalone_library())?)?;
    write_new(&dir.join(format!("{s}_words.json")), "[]\n")?;
    write_project(&dir, name, t, &format!("{s}_words.json"), true)
}

// ------------------------------------------------------------ covers

fn shift_keys(v: &mut Value, d: f64) {
    match v {
        Value::Object(o) => {
            if o.contains_key("v") {
                if let Some(x) = o.get("t").and_then(|x| x.as_f64()) {
                    o.insert("t".into(), json!(x + d));
                }
            }
            if let Some(Value::Array(sh)) = o.get_mut("shake") {
                for s in sh {
                    if let Some(x) = s.get("t").and_then(|x| x.as_f64()) {
                        s["t"] = json!(x + d);
                    }
                }
            }
            for (k, x) in o.iter_mut() {
                if k != "shake" {
                    shift_keys(x, d);
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| shift_keys(x, d)),
        _ => {}
    }
}

/// The timeline's frame at `t` as a cover: the layers on screen then (not
/// sound or captions), moved in time so the cover's one frame is that frame,
/// with their keyframes kept so they stay editable.
pub fn cover_from_frame(timeline: &Scene, t: f32) -> Scene {
    let mut layers = vec![];
    for l in &timeline.layers {
        if matches!(l.kind, LayerKind::Audio(_) | LayerKind::Captions(_)) || t < l.t_in || l.t_out.is_some_and(|o| t >= o) {
            continue;
        }
        let mut l: Layer = l.clone();
        // keep the media where it is at t, then slide t to 0
        l.retime_in(t);
        l.audio = None;
        let Ok(mut v) = serde_json::to_value(&l) else { continue };
        crate::parts::shift_layer_json(&mut v, -(t as f64));
        if let Some(o) = v.as_object_mut() {
            o.remove("out");
        }
        if let Ok(l) = serde_json::from_value::<Layer>(v) {
            layers.push(l);
        }
    }
    let mut cover = timeline.clone_shallow();
    if let Ok(mut cam) = serde_json::to_value(&timeline.camera) {
        shift_keys(&mut cam, -(t as f64));
        if let Ok(c) = serde_json::from_value(cam) {
            cover.camera = c;
        }
    }
    cover.layers = layers;
    cover.duration = (1.0 / timeline.fps.max(1.0) * 10000.0).round() / 10000.0;
    cover.audio = None;
    cover.words = None;
    cover.sounds = vec![];
    cover.music = None;
    cover.vo = None;
    cover.master = None;
    cover.bed = None;
    cover.notes = format!("Cover from the timeline's frame at {t:.2} s.");
    cover
}

/// FNV-1a, stable across builds (unlike std's hasher).
fn fnv(h: &mut u64, bytes: &[u8]) {
    for b in bytes {
        *h = (*h ^ *b as u64).wrapping_mul(0x100000001b3);
    }
}

fn collect_paths(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(o) => {
            for (k, x) in o {
                if k == "path" {
                    if let Some(s) = x.as_str() {
                        out.push(s.to_string());
                    }
                }
                collect_paths(x, out);
            }
        }
        Value::Array(a) => a.iter().for_each(|x| collect_paths(x, out)),
        _ => {}
    }
}

/// A key for a scene's look: its bytes plus the mtimes of the files it
/// names (images, videos, components), so editing any of them re-renders.
pub fn scene_hash(scene_file: &Path, root: &Path, px: u32) -> Option<u64> {
    let bytes = std::fs::read(scene_file).ok()?;
    let mut h = 0xcbf29ce484222325u64;
    fnv(&mut h, &bytes);
    fnv(&mut h, &px.to_le_bytes());
    let v: Value = serde_json::from_slice(&bytes).ok()?;
    let mut paths = vec![];
    collect_paths(&v, &mut paths);
    paths.sort();
    paths.dedup();
    for p in paths {
        let abs = if Path::new(&p).is_absolute() { PathBuf::from(&p) } else { root.join(&p) };
        let t = mtime(&abs).and_then(|m| m.duration_since(SystemTime::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
        fnv(&mut h, p.as_bytes());
        fnv(&mut h, &t.to_le_bytes());
    }
    Some(h)
}

/// Render a scene file's frame at `t` on the CPU, its longer side `px` (0: full size).
pub fn render_file(scene_file: &Path, t: f32, px: u32) -> Result<image::RgbaImage> {
    let scene = Scene::load(scene_file)?;
    let mut assets = crate::Assets::new(crate::scene::find_root(scene_file));
    let res = if px == 0 { 1.0 } else { (px as f32 / scene.width.max(scene.height).max(1) as f32).min(1.0) };
    let (img, _errs) = crate::render_still(&scene, &mut assets, t.min(scene.duration).max(0.0), res);
    Ok(img)
}

/// The project's thumbnail as a cached PNG in <root>/renders/cache/covers/:
/// the cover, or (without one) the timeline's middle frame. Re-rendered when
/// the cover or anything it shows changes.
pub fn thumbnail(p: &Project, px: u32) -> Result<PathBuf> {
    let (src, t) = if p.has_cover() { (p.cover.clone(), 0.0) } else { (p.timeline.clone(), p.duration / 2.0) };
    let h = scene_hash(&src, &p.root, px).context("reading the cover")?;
    let dir = p.root.join(THUMB_DIR);
    let slug = p.slug();
    let out = dir.join(format!("{slug}_{h:016x}.png"));
    if out.is_file() {
        return Ok(out);
    }
    let img = render_file(&src, t, px)?;
    std::fs::create_dir_all(&dir)?;
    // drop this project's stale thumbnails
    for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().to_string();
        if let Some(rest) = n.strip_prefix(&format!("{slug}_")) {
            if rest.len() == 20 && rest.ends_with(".png") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let tmp = dir.join(format!(".{slug}_{h:016x}.png.tmp"));
    img.save_with_format(&tmp, image::ImageFormat::Png)?;
    std::fs::rename(&tmp, &out)?;
    Ok(out)
}

/// "1:25".
pub fn duration_label(secs: f32) -> String {
    let s = secs.max(0.0).round() as u32;
    format!("{}:{:02}", s / 60, s % 60)
}

/// "just now", "5 min ago", "3 h ago", "2 d ago", "2026-11-02".
pub fn ago_label(t: SystemTime) -> String {
    let Ok(d) = SystemTime::now().duration_since(t) else { return "just now".into() };
    let s = d.as_secs();
    match s {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", s / 60),
        3600..=86_399 => format!("{} h ago", s / 3600),
        86_400..=2_591_999 => format!("{} d ago", s / 86_400),
        _ => {
            let secs = t.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
            let (y, m, d) = civil(secs.div_euclid(86_400));
            format!("{y:04}-{m:02}-{d:02}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cutout_proj_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::canonicalize(&d).unwrap()
    }

    fn scene_json(dur: f32, w: u32, h: u32) -> String {
        format!(r#"{{"version":1,"width":{w},"height":{h},"duration":{dur},"layers":[{{"id":"bg","type":"solid","color":[200,40,40,255],"size":[{w},{h}],"transform":{{"position":[{},{}]}}}}]}}"#, w / 2, h / 2)
    }

    fn put(p: &Path, s: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, s).unwrap();
    }

    /// Editing/{Reels (reels repo), vlogs/{philly, ski}, minecraft (shared library)}.
    fn editing_tree(root: &Path) {
        let reels = root.join("Reels");
        put(&reels.join("scripts/cutout/library.json"), r#"{"shelves": [{"name": "Backdrops", "dir": "assets/backdrops"}]}"#);
        std::fs::create_dir_all(reels.join("assets/backdrops")).unwrap();
        image::RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255])).save(reels.join("assets/backdrops/bg.png")).unwrap();
        for (s, d) in [("coinrun", 60.0), ("subliminal", 85.9)] {
            let dir = reels.join(SCENES_DIR).join(s);
            put(&dir.join(format!("{s}.json")), &scene_json(d, 1080, 1920));
            put(&dir.join("cover.json"), &scene_json(0.0333, 1080, 1920));
            put(&dir.join("inserts/parts_x.json"), &scene_json(1.0, 1080, 1920));
        }
        // a loose scene next to the project folders is not a project
        put(&reels.join(SCENES_DIR).join("indra.json"), &scene_json(3.0, 1080, 1920));
        // takes/ and renders/ are never entered
        put(&reels.join("takes/x/x.json"), &scene_json(3.0, 1080, 1920));
        put(&reels.join("renders/autosave/y/y.json"), &scene_json(3.0, 1080, 1920));
        // vlogs: standalone projects (own assets + library)
        new_standalone(&root.join("vlogs"), "Day in Philly", Template::Horizontal).unwrap();
        let ski = root.join("vlogs/ski");
        put(&ski.join("ski.json"), &scene_json(120.0, 1920, 1080));
        std::fs::create_dir_all(ski.join("assets")).unwrap();
        put(&ski.join("library.json"), r#"{"shelves": [{"name": "Clips", "dir": "assets"}]}"#);
        // minecraft: a workspace with a shared library at its top
        let mc = root.join("minecraft");
        put(&mc.join("library.json"), r#"{"shelves": [{"name": "Skins", "dir": "assets/skins"}]}"#);
        std::fs::create_dir_all(mc.join("assets/skins")).unwrap();
        put(&mc.join("ep1/ep1.json"), &scene_json(30.0, 1920, 1080));
        put(&mc.join("ep2/ep2.json"), &scene_json(40.0, 1920, 1080));
    }

    #[test]
    fn scans_workspaces_and_folders() {
        let root = tmp("scan");
        editing_tree(&root);
        let ws = scan(&root);
        let names: Vec<&str> = ws.iter().map(|w| w.name.as_str()).collect();
        assert_eq!(names, ["minecraft", "Reels", "vlogs"]);
        let reels = &ws[1];
        assert_eq!(reels.kind, GroupKind::Workspace);
        assert_eq!(reels.library.as_deref(), Some(root.join("Reels/scripts/cutout/library.json").as_path()));
        let mut slugs: Vec<String> = reels.projects.iter().map(|p| p.slug()).collect();
        slugs.sort();
        assert_eq!(slugs, ["coinrun", "subliminal"]);
        let sub = reels.projects.iter().find(|p| p.slug() == "subliminal").unwrap();
        assert_eq!(sub.name, "Subliminal");
        assert!(sub.has_cover() && !sub.has_manifest && !sub.standalone());
        assert_eq!(sub.root, root.join("Reels"));
        assert!((sub.duration - 85.9).abs() < 1e-3);
        assert_eq!(reels.projects_dir(), root.join("Reels").join(SCENES_DIR));

        let mc = &ws[0];
        assert_eq!(mc.kind, GroupKind::Workspace);
        assert_eq!(mc.projects.len(), 2);
        assert!(mc.projects.iter().all(|p| p.root == root.join("minecraft")));
        assert_eq!(mc.projects_dir(), root.join("minecraft"));

        let vlogs = &ws[2];
        assert_eq!(vlogs.kind, GroupKind::Folder);
        assert_eq!(vlogs.projects.len(), 2);
        let philly = vlogs.projects.iter().find(|p| p.slug() == "day_in_philly").unwrap();
        assert_eq!(philly.name, "Day in Philly");
        assert!(philly.has_manifest && philly.has_cover() && philly.standalone());
        assert_eq!((philly.width, philly.height), (1920, 1080));
        let ski = vlogs.projects.iter().find(|p| p.slug() == "ski").unwrap();
        assert!(ski.standalone() && !ski.has_cover());

        // a shallow scan stops before the reels' scenes
        assert!(scan_depth(&root, 2).iter().all(|w| w.name != "Reels"));
        // the editing root can itself be a workspace
        let only = scan(&root.join("Reels"));
        assert_eq!(only.len(), 1);
        assert_eq!(only[0].projects.len(), 2);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn libraries_resolve_per_project() {
        use crate::library::Library;
        let root = tmp("lib");
        editing_tree(&root);
        // a standalone project inside a workspace: its own library wins
        let inner = new_standalone(&root.join("minecraft"), "Speedrun", Template::Vertical).unwrap();
        assert_eq!(inner.root, inner.dir);
        let lib = Library::find(Some(&inner.timeline), &inner.root);
        assert_eq!(lib.file.as_deref(), Some(inner.dir.join("library.json").as_path()));
        assert_eq!(lib.shelves[0].name, "Footage");
        // reels projects reach the workspace's library and assets
        let sub = Project::at(&root.join("Reels").join(SCENES_DIR).join("subliminal")).unwrap();
        let lib = Library::find(Some(&sub.timeline), &sub.root);
        assert_eq!(lib.file.as_deref(), Some(root.join("Reels/scripts/cutout/library.json").as_path()));
        let assets = crate::Assets::new(sub.root.clone());
        assert!(assets.resolve("assets/backdrops/bg.png").is_file());
        assert_eq!(lib.items(&lib.shelves[0]).len(), 1);
        // minecraft episodes share the workspace library
        let ep = Project::at(&root.join("minecraft/ep1")).unwrap();
        let lib = Library::find(Some(&ep.timeline), &ep.root);
        assert_eq!(lib.file.as_deref(), Some(root.join("minecraft/library.json").as_path()));
        // standalone vlog
        let ski = Project::at(&root.join("vlogs/ski")).unwrap();
        let lib = Library::find(Some(&ski.timeline), &ski.root);
        assert_eq!(lib.shelves[0].name, "Clips");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn new_projects() {
        let root = tmp("new");
        editing_tree(&root);
        let p = new_project(&root.join("Reels"), "Moloch's Bargain", Template::Vertical).unwrap();
        assert_eq!(p.dir, root.join("Reels").join(SCENES_DIR).join("moloch_s_bargain"));
        assert_eq!(p.name, "Moloch's Bargain");
        assert!(p.dir.join("inserts").is_dir() && p.has_cover());
        let tl = Scene::load(&p.timeline).unwrap();
        assert_eq!((tl.width, tl.height, tl.fps), (1080, 1920, 30.0));
        assert_eq!(tl.words.as_ref().unwrap().path, "scripts/cutout/scenes/moloch_s_bargain/moloch_s_bargain_words.json");
        assert!(root.join("Reels").join(&tl.words.as_ref().unwrap().path).is_file());
        assert!(tl.layers.iter().any(|l| matches!(l.kind, LayerKind::Captions(_))));
        let cover = Scene::load(&p.cover).unwrap();
        assert_eq!(cover.frame_count(), 1);
        assert!(new_project(&root.join("Reels"), "Moloch's Bargain", Template::Vertical).is_err());
        // minecraft has no scenes folder: the project sits at the workspace top
        let e3 = new_project(&root.join("minecraft"), "ep3", Template::Horizontal).unwrap();
        assert_eq!(e3.dir, root.join("minecraft/ep3"));
        assert_eq!(e3.root, root.join("minecraft"));
        assert_eq!(Scene::load(&e3.timeline).unwrap().words.unwrap().path, "ep3/ep3_words.json");
        // standalone: words relative to its own folder, square
        let sq = new_standalone(&root, "Square thing", Template::Square).unwrap();
        let tl = Scene::load(&sq.timeline).unwrap();
        assert_eq!((tl.width, tl.height), (1080, 1080));
        assert!(sq.root.join(&tl.words.unwrap().path).is_file());
        assert_eq!(Project::of(&sq.cover).unwrap().dir, sq.dir);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn cover_from_a_frame_keeps_the_picture() {
        let tl: Scene = serde_json::from_str(
            r#"{"duration": 10, "width": 100, "height": 100, "layers": [
              {"id": "early", "type": "solid", "color": [255,0,0,255], "size": [100,100], "out": 2, "transform": {"position": [50,50]}},
              {"id": "box", "type": "solid", "color": [0,0,255,255], "size": [40,40], "in": 3, "out": 8,
               "transform": {"position": [{"t": 3, "v": [20,50]}, {"t": 7, "v": [80,50]}]}},
              {"id": "cap", "type": "captions", "words": "scene"}
            ]}"#,
        )
        .unwrap();
        let c = cover_from_frame(&tl, 5.0);
        assert_eq!(c.layers.len(), 1);
        let b = &c.layers[0];
        assert_eq!((b.t_in, b.t_out), (0.0, None));
        let pos = b.transform.position.eval(0.0);
        assert!((pos[0] - 50.0).abs() < 1e-3, "{pos:?}");
        assert_eq!(c.frame_count(), 1);
        let mut assets = crate::Assets::new(std::env::temp_dir());
        let (a, _) = crate::render_still(&tl, &mut assets, 5.0, 1.0);
        let (b, _) = crate::render_still(&c, &mut assets, 0.0, 1.0);
        assert_eq!(a.as_raw(), b.as_raw());
    }

    #[test]
    fn thumbnails_cache_by_content() {
        let root = tmp("thumb");
        let p = new_standalone(&root, "Thumb test", Template::Vertical).unwrap();
        let a = thumbnail(&p, 96).unwrap();
        assert!(a.starts_with(p.dir.join(THUMB_DIR)));
        let img = image::open(&a).unwrap();
        assert_eq!((img.width(), img.height()), (54, 96));
        assert_eq!(thumbnail(&p, 96).unwrap(), a);
        // editing the cover makes a new one and drops the old
        let mut c = Scene::load(&p.cover).unwrap();
        c.layers[0].id = "bg2".into();
        c.save(&p.cover).unwrap();
        let b = thumbnail(&p, 96).unwrap();
        assert_ne!(a, b);
        assert!(!a.exists() && b.exists());
        // no cover: the timeline's middle frame
        std::fs::remove_file(&p.cover).unwrap();
        let p = Project::at(&p.dir).unwrap();
        assert!(thumbnail(&p, 96).unwrap().is_file());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn labels() {
        assert_eq!(duration_label(85.9), "1:26");
        assert_eq!(display_name("forbidden_r1"), "Forbidden r1");
        assert_eq!(display_name("McDonald"), "McDonald");
        assert_eq!(slug("Day in Philly!"), "day_in_philly");
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(20_801), (2026, 12, 14));
        assert_eq!(today().len(), 10);
    }

    #[test]
    fn projects_folder_wins_over_scripts_cutout_scenes() {
        let ws = std::env::temp_dir().join(format!("cutout_projects_dir_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(ws.join(SCENES_DIR)).unwrap();
        assert_eq!(scenes_dir(&ws), Some(ws.join(SCENES_DIR)));
        std::fs::create_dir_all(ws.join(PROJECTS_DIR)).unwrap();
        assert_eq!(scenes_dir(&ws), Some(ws.join(PROJECTS_DIR)));
        let _ = std::fs::remove_dir_all(&ws);
    }
}
