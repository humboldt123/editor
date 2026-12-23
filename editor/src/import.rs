//! Getting files in: dropped from Finder anywhere on the window, or picked
//! with ⌘⇧I. Dropped on the project browser they become a new project shaped
//! like the first video; on a timeline row they land there; on the picture a
//! photo goes on top at that spot; anywhere else they line up after the last
//! clip. Files are read where they are, never copied (photos macOS has to
//! convert, like HEIC, get a JPEG in the project's assets/images).

use crate::{App, ACCENT};
use cutout_core::cut::{self, Item, Where};
use cutout_core::library::MediaKind;
use cutout_core::project::{self, Template};
use eframe::egui::{self, pos2, vec2, Color32, Pos2, Rect};
use egui_phosphor::regular as ph;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

type Slot = Arc<Mutex<Option<Vec<Result<Item, String>>>>>;

struct Job {
    slot: Slot,
    n: usize,
    /// The scene they were dropped on.
    path: Option<PathBuf>,
    at: Where,
    /// A project made for this drop: shape it like the first video.
    fresh: bool,
}

pub struct Import {
    jobs: Vec<Job>,
    test_drop: Option<std::ffi::OsString>,
}
impl Default for Import {
    fn default() -> Self {
        Import { jobs: vec![], test_drop: std::env::var_os("CUTOUT_DROP") }
    }
}

/// Where the timeline's rows are on screen (left by `timeline::body` each frame).
#[derive(Clone, Default)]
pub struct Rows {
    pub area: Option<Rect>,
    pub left: f32,
    pub scroll_t: f32,
    pub pps: f32,
    pub tracks: Vec<(u32, f32, f32)>,
}
pub fn rows_id() -> egui::Id {
    egui::Id::new("timeline_rows")
}

#[cfg(target_os = "macos")]
fn mouse_on_screen() -> Option<(f64, f64)> {
    // the window gets no mouse events while Finder drags over it
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Point {
        x: f64,
        y: f64,
    }
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGEventCreate(source: *const std::ffi::c_void) -> *mut std::ffi::c_void;
        fn CGEventGetLocation(event: *mut std::ffi::c_void) -> Point;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(p: *const std::ffi::c_void);
    }
    unsafe {
        let e = CGEventCreate(std::ptr::null());
        if e.is_null() {
            return None;
        }
        let p = CGEventGetLocation(e);
        CFRelease(e);
        Some((p.x, p.y))
    }
}
#[cfg(not(target_os = "macos"))]
fn mouse_on_screen() -> Option<(f64, f64)> {
    None
}

fn pointer(ctx: &egui::Context) -> Option<Pos2> {
    let z = ctx.zoom_factor();
    mouse_on_screen()
        .zip(ctx.input(|i| i.viewport().inner_rect))
        .map(|((x, y), r)| pos2(x as f32 / z - r.min.x, y as f32 / z - r.min.y))
        .or_else(|| ctx.pointer_latest_pos())
}

/// Files as given, folders opened up one level, in name order (IMG_2 before IMG_10).
fn expand(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut v = vec![];
    for p in paths {
        if p.is_dir() {
            v.extend(std::fs::read_dir(&p).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_file() && cut::importable(p)));
        } else {
            v.push(p);
        }
    }
    v.sort_by_cached_key(|p| natural(&p.file_name().map_or(String::new(), |n| n.to_string_lossy().to_lowercase())));
    v
}
/// Numbers padded, so sorting as text sorts them as numbers.
fn natural(s: &str) -> String {
    let (mut out, mut digits) = (String::new(), String::new());
    for c in s.chars().chain(['\0']) {
        if c.is_ascii_digit() {
            digits.push(c);
        } else {
            if !digits.is_empty() {
                out += &format!("{:0>20}", digits);
                digits.clear();
            }
            out.push(c);
        }
    }
    out
}

/// What dropping at `pos` does, and the box to light up.
fn target(app: &App, ctx: &egui::Context, pos: Option<Pos2>) -> (Where, &'static str, Option<Rect>) {
    let Some(p) = pos else { return (Where::End, "Drop to add at the end", None) };
    let rows: Rows = ctx.data(|d| d.get_temp(rows_id())).unwrap_or_default();
    if let Some(area) = rows.area.filter(|a| a.contains(p)) {
        let t = app.quantize((rows.scroll_t + (p.x - rows.left) / rows.pps.max(1.0)).max(0.0));
        if let Some(&(track, y0, y1)) = rows.tracks.iter().find(|r| p.y >= r.1 && p.y < r.2) {
            let row = Rect::from_min_max(pos2(rows.left, y0), pos2(area.max.x, y1));
            return if p.x < rows.left {
                (Where::End, "Drop to add at the end", Some(area))
            } else if cut::main_track(&app.scene) == Some(track) {
                (Where::Insert { t }, "Drop to put it between these clips", Some(row))
            } else {
                (Where::Track { track, t }, "Drop to put it here", Some(row))
            };
        }
        return (Where::End, "Drop to add at the end", Some(area));
    }
    let stage = ctx.data(|d| d.get_temp::<(Rect, f32)>(egui::Id::new("stage_canvas")));
    if let Some((r, k)) = stage.filter(|(r, _)| r.contains(p)) {
        if cut::has_footage(&app.scene) {
            let at = [((p.x - r.min.x) / k).round(), ((p.y - r.min.y) / k).round()];
            return (Where::Over { t: app.quantize(app.t), at: Some(at) }, "Drop to lay it over the video here", Some(r));
        }
        return (Where::End, "Drop to add", Some(r));
    }
    (Where::End, "Drop to add at the end", None)
}

/// Every frame, before anything else is drawn: drops, the hint while files
/// hover, and finished imports.
pub fn poll(app: &mut App, ctx: &egui::Context) {
    let (hover, dropped) = ctx.input(|i| (i.raw.hovered_files.len(), i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect::<Vec<_>>()));
    if hover > 0 {
        ctx.request_repaint();
        let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("drop_hint")));
        let screen = ctx.screen_rect();
        let pos = pointer(ctx);
        let (_, text, zone) = if app.browser.open { (Where::End, "Drop to start a new project with this", Some(screen)) } else { target(app, ctx, pos) };
        p.rect_filled(screen, 0.0, Color32::from_black_alpha(60));
        let zone = zone.unwrap_or(screen).shrink(3.0);
        p.rect(zone, 6.0, ACCENT.gamma_multiply(0.18), egui::Stroke::new(2.5f32, ACCENT), egui::StrokeKind::Inside);
        let g = p.layout_no_wrap(format!("{}  {text}", ph::DOWNLOAD_SIMPLE), egui::FontId::proportional(16.0), Color32::WHITE);
        let c = pos.map_or(screen.center(), |q| q + vec2(0.0, -34.0));
        let r = Rect::from_center_size(c, g.size() + vec2(24.0, 14.0));
        let r = r.translate(vec2((screen.min.x + 8.0 - r.min.x).max(0.0) + (screen.max.x - 8.0 - r.max.x).min(0.0), (screen.min.y + 8.0 - r.min.y).max(0.0)));
        p.rect_filled(r, 6.0, Color32::from_rgb(150, 84, 34));
        p.galley(r.min + vec2(12.0, 7.0), g, Color32::WHITE);
    }
    let mut dropped = dropped;
    // CUTOUT_DROP=a.mov:b.jpg stands in for a drop, for testing
    if ctx.cumulative_pass_nr() > 5 {
        if let Some(v) = app.import.test_drop.take() {
            dropped.extend(std::env::split_paths(&v));
        }
    }
    if !dropped.is_empty() {
        // a scene file opens
        if let [one] = dropped.as_slice() {
            if one.extension().is_some_and(|e| e == "json") {
                if app.dirty && app.path.is_some() {
                    app.save();
                }
                app.browser.cover = None;
                app.open(one);
                app.browser.open = false;
                return;
            }
        }
        let at = target(app, ctx, pointer(ctx)).0;
        start(app, dropped, at);
    }
    if !app.browser.open && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::I)) {
        pick(app);
    }
    finish(app);
    if app.import.test_drop.is_some() || app.mouse_script() {
        ctx.request_repaint();
    }
    if !app.import.jobs.is_empty() {
        ctx.request_repaint_after(std::time::Duration::from_millis(60));
    }
}

pub fn busy(app: &App) -> Option<String> {
    let n: usize = app.import.jobs.iter().map(|j| j.n).sum();
    (n > 0).then(|| format!("Reading {n} file{}…", if n == 1 { "" } else { "s" }))
}

/// Choose files, for people who like dialogs.
pub fn pick(app: &mut App) {
    let v = rfd::FileDialog::new()
        .add_filter("Videos, photos, sound", &["mp4", "mov", "m4v", "webm", "mkv", "gif", "png", "jpg", "jpeg", "heic", "heif", "webp", "tif", "tiff", "mp3", "wav", "m4a", "aac", "flac", "ogg"])
        .pick_files();
    if let Some(v) = v {
        // a hand-timed scene gets them at the playhead, on top
        let at = if app.scene.fit_length || !cut::has_footage(&app.scene) { Where::End } else { Where::Over { t: app.quantize(app.t), at: None } };
        start(app, v, at);
    }
}

fn start(app: &mut App, paths: Vec<PathBuf>, at: Where) {
    let files = expand(paths);
    let (ok, bad): (Vec<PathBuf>, Vec<PathBuf>) = files.into_iter().partition(|p| cut::importable(p));
    if ok.is_empty() {
        let name = |p: &PathBuf| p.file_name().map_or(String::new(), |n| n.to_string_lossy().to_string());
        app.status = bad.first().map_or("that folder has no videos, photos or sound".into(), |p| format!("can't use {}: drop videos, photos or sound", name(p)));
        return;
    }
    let mut fresh = false;
    let mut at = at;
    if app.browser.open {
        if let Err(e) = new_project_for(app, &ok[0]) {
            app.status = format!("new project: {e:#}");
            return;
        }
        fresh = true;
        at = Where::End;
    }
    let slot: Slot = Default::default();
    app.import.jobs.push(Job { slot: slot.clone(), n: ok.len(), path: app.path.clone(), at, fresh });
    let root = app.assets.root.clone();
    std::thread::spawn(move || {
        // a few at a time: converting photos is work, and playback may be running
        let v = Mutex::new(vec![None; ok.len()]);
        let next = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..4.min(ok.len()) {
                s.spawn(|| loop {
                    let k = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(f) = ok.get(k) else { break };
                    let r = cut::prepare(&root, f).map_err(|e| format!("{}: {e:#}", f.file_name().map_or(String::new(), |n| n.to_string_lossy().to_string())));
                    v.lock().unwrap()[k] = Some(r);
                });
            }
        });
        *slot.lock().unwrap() = Some(v.into_inner().unwrap().into_iter().map(|r| r.unwrap_or_else(|| Err("not read".into()))).collect());
    });
}

/// A project named after the file, in the editing folder.
fn new_project_for(app: &mut App, first: &Path) -> anyhow::Result<()> {
    let root = app.browser.settings.root();
    std::fs::create_dir_all(&root)?;
    let stem = first.file_stem().map_or("untitled".into(), |s| s.to_string_lossy().to_string());
    let mut name = stem.clone();
    let mut n = 2;
    while root.join(project::slug(&name)).exists() {
        name = format!("{stem} {n}");
        n += 1;
    }
    let p = project::new_standalone(&root, &name, Template::Horizontal)?;
    app.open_project(&p);
    app.browser.rescan();
    Ok(())
}

fn finish(app: &mut App) {
    let mut k = 0;
    while k < app.import.jobs.len() {
        let got = app.import.jobs[k].slot.lock().unwrap().take();
        let Some(res) = got else {
            k += 1;
            continue;
        };
        let job = app.import.jobs.remove(k);
        if job.path != app.path {
            app.status = "the files came in after you switched projects: drop them again".into();
            continue;
        }
        let mut errs = vec![];
        let items: Vec<Item> = res.into_iter().filter_map(|r| r.map_err(|e| errs.push(e)).ok()).collect();
        if !items.is_empty() {
            add(app, &items, job.at, job.fresh);
        }
        if let Some(e) = errs.first() {
            app.status = format!("{}{e}{}", if items.is_empty() { String::new() } else { format!("added {}, but not ", items.len()) }, if errs.len() > 1 { format!(" (and {} more)", errs.len() - 1) } else { String::new() });
        }
    }
}

fn add(app: &mut App, items: &[Item], at: Where, fresh: bool) {
    if crate::projects::in_cover(app) {
        // a cover is one frame: photos go on top and stay for all of it
        let (d, fit) = (app.scene.duration, app.scene.fit_length);
        let photos: Vec<Item> = items.iter().filter(|i| i.kind == MediaKind::Image).cloned().collect();
        let new = cut::place(&mut app.scene, &photos, Where::Over { t: 0.0, at: None });
        (app.scene.duration, app.scene.fit_length) = (d, fit);
        for &i in &new {
            (app.scene.layers[i].t_in, app.scene.layers[i].t_out) = (0.0, None);
        }
        select(app, new);
        app.edited();
        return;
    }
    if fresh {
        cut::match_first(&mut app.scene, &app.assets.root, items);
    }
    let first = !cut::has_footage(&app.scene);
    let new = cut::place(&mut app.scene, items, at);
    if first && app.scene.fit_length {
        app.ripple = true;
    }
    let sound = new.iter().filter(|&&i| app.scene.layers[i].audio.is_some()).count();
    let hdr = items.iter().filter(|i| i.color.is_some()).count();
    app.status = format!("added {} ({:.1} s in all)", if new.len() == 1 { items[0].name.clone() } else { format!("{} files", new.len()) }, app.scene.duration);
    if sound > 0 {
        app.status += if sound == new.len() { ", with sound" } else { ", videos with their sound" };
    }
    if hdr > 0 {
        app.status += "; HDR colors converted to normal video";
    }
    select(app, new);
    app.tl.pps = 0.0;
    app.edited();
    app.look_for_proxies();
    if fresh {
        app.save();
    }
}

fn select(app: &mut App, new: Vec<usize>) {
    app.tl.sel.clear();
    app.tl.curve = None;
    app.selected = new.last().copied();
    app.tl.clips = new;
}

/// "Drop something here" over a project with nothing in it.
pub fn empty_hint(app: &mut App, ctx: &egui::Context) {
    if !app.scene.layers.is_empty() || app.browser.open || !app.import.jobs.is_empty() {
        return;
    }
    let Some((r, _)) = ctx.data(|d| d.get_temp::<(Rect, f32)>(egui::Id::new("stage_canvas"))) else { return };
    let mut go = false;
    egui::Area::new(egui::Id::new("empty_hint")).order(egui::Order::Middle).pivot(egui::Align2::CENTER_CENTER).fixed_pos(r.center()).show(ctx, |ui| {
        ui.vertical_centered(|ui| {
            ui.label(egui::RichText::new(ph::DOWNLOAD_SIMPLE).size(34.0).color(ACCENT));
            ui.label(egui::RichText::new("Drop videos, photos or a song here").size(16.0).color(Color32::WHITE));
            ui.add_space(4.0);
            go = ui.button("Choose files…  ⌘⇧I").clicked();
        });
    });
    if go {
        pick(app);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn camera_roll_order() {
        let mut v = vec!["img_10.mov", "img_9.mov", "a.mp4", "img_9b.mov"];
        v.sort_by_cached_key(|s| super::natural(s));
        assert_eq!(v, ["a.mp4", "img_9.mov", "img_9b.mov", "img_10.mov"]);
    }
}
