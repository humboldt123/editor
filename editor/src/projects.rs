//! The project browser (shown on launch without a scene, and with ⌘O or the
//! toolbar's folder button) and the Cover tab: each project's cover.json
//! opened on the stage as a one-frame scene, with the profile-grid crop guide.
//!
//! Projects and workspaces come from `cutout_core::project`; cover
//! thumbnails render on one worker thread with the CPU renderer and are
//! cached as PNGs in <root>/renders/cache/covers/.

use crate::timeline::{T_DEFAULT, T_SUBDUED};
use crate::{App, ACCENT};
use cutout_core::project::{self, GroupKind, Project, Template, Workspace};
use cutout_core::Scene;
use eframe::egui::{self, pos2, vec2, Color32, RichText, Rect, Sense, Stroke};
use egui_phosphor::regular as ph;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const RECENT_MAX: usize = 8;
const CARD_H: f32 = 236.0;

/// Editor settings kept between runs (~/Library/Application Support/cutout/settings.json).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Settings {
    /// Folder the browser scans (default ~/Documents/Editing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editing_root: Option<PathBuf>,
    /// Timelines opened lately, newest first.
    #[serde(default)]
    pub recent: Vec<PathBuf>,
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/".into()))
}

impl Settings {
    fn file() -> PathBuf {
        home().join("Library/Application Support/cutout/settings.json")
    }
    pub fn load() -> Settings {
        std::fs::read_to_string(Self::file()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }
    pub fn save(&self) {
        let f = Self::file();
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(f, s);
        }
    }
    pub fn root(&self) -> PathBuf {
        self.editing_root.clone().unwrap_or_else(|| home().join("Documents/Editing"))
    }
}

enum Thumb {
    Queued,
    Tex(egui::TextureHandle),
    Failed(String),
}

type Done = Arc<Mutex<Vec<(PathBuf, Result<egui::ColorImage, String>)>>>;

struct NewDialog {
    /// Standalone (own assets + library) or in a workspace.
    standalone: bool,
    /// Workspace folder, or the folder a standalone project goes in.
    parent: PathBuf,
    name: String,
    template: Template,
    error: Option<String>,
}

/// Which timeline a cover being edited belongs to.
pub struct CoverMode {
    pub timeline: PathBuf,
    pub cover: PathBuf,
    /// The timeline's playhead when the cover opened.
    pub t: f32,
}

pub struct Browser {
    pub open: bool,
    pub settings: Settings,
    groups: Option<Vec<Workspace>>,
    scan: Option<Arc<Mutex<Option<Vec<Workspace>>>>>,
    search: String,
    thumbs: HashMap<PathBuf, Thumb>,
    queue: Arc<Mutex<VecDeque<Project>>>,
    done: Done,
    worker: bool,
    new: Option<NewDialog>,
    pub cover: Option<CoverMode>,
    cover_export: Option<Arc<Mutex<Option<String>>>>,
}

impl Default for Browser {
    fn default() -> Self {
        Browser {
            open: false,
            settings: Settings::load(),
            groups: None,
            scan: None,
            search: String::new(),
            thumbs: HashMap::new(),
            queue: Default::default(),
            done: Default::default(),
            worker: false,
            new: None,
            cover: None,
            cover_export: None,
        }
    }
}

impl Browser {
    pub fn show(&mut self) {
        self.open = true;
        self.rescan();
    }

    /// Look for projects again (off the UI thread).
    pub fn rescan(&mut self) {
        let slot = Arc::new(Mutex::new(None));
        self.scan = Some(slot.clone());
        let root = self.settings.root();
        std::thread::spawn(move || {
            let root = std::fs::canonicalize(&root).unwrap_or(root);
            *slot.lock().unwrap() = Some(project::scan(&root));
        });
    }

    fn poll_scan(&mut self) {
        let Some(s) = &self.scan else { return };
        let got = s.lock().unwrap().take();
        if let Some(g) = got {
            self.groups = Some(g);
            self.scan = None;
            // re-check thumbnails: a cover may have changed since
            self.thumbs.retain(|_, t| matches!(t, Thumb::Queued));
        }
    }

    pub fn remember(&mut self, timeline: &Path) {
        let p = std::fs::canonicalize(timeline).unwrap_or(timeline.to_path_buf());
        self.settings.recent.retain(|r| r != &p);
        self.settings.recent.insert(0, p);
        self.settings.recent.truncate(RECENT_MAX);
        self.settings.save();
    }

    fn thumb(&mut self, ctx: &egui::Context, p: &Project) -> Option<&Thumb> {
        if !self.thumbs.contains_key(&p.dir) {
            self.thumbs.insert(p.dir.clone(), Thumb::Queued);
            self.queue.lock().unwrap().push_back(p.clone());
            if !self.worker {
                self.worker = true;
                let (q, done, ctx) = (self.queue.clone(), self.done.clone(), ctx.clone());
                // one thread: covers decode big images and the machine is busy enough
                std::thread::spawn(move || loop {
                    let next = q.lock().unwrap().pop_front();
                    let Some(p) = next else {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                        continue;
                    };
                    let img = project::thumbnail(&p, project::THUMB_PX)
                        .map_err(|e| format!("{e:#}"))
                        .and_then(|f| image::open(&f).map_err(|e| e.to_string()))
                        .map(|i| {
                            let i = i.to_rgba8();
                            egui::ColorImage::from_rgba_unmultiplied([i.width() as usize, i.height() as usize], i.as_raw())
                        });
                    done.lock().unwrap().push((p.dir, img));
                    ctx.request_repaint();
                });
            }
        }
        self.thumbs.get(&p.dir)
    }

    fn collect_thumbs(&mut self, ctx: &egui::Context) {
        let got: Vec<_> = std::mem::take(&mut *self.done.lock().unwrap());
        for (dir, r) in got {
            let t = match r {
                Ok(img) => Thumb::Tex(ctx.load_texture(format!("project:{}", dir.display()), img, egui::TextureOptions::LINEAR)),
                Err(e) => Thumb::Failed(e),
            };
            self.thumbs.insert(dir, t);
        }
    }
}

// ------------------------------------------------------------ opening

impl App {
    pub fn open_project(&mut self, p: &Project) {
        if self.dirty {
            self.save();
            if self.dirty {
                return;
            }
        }
        self.comp_trail.clear();
        self.browser.cover = None;
        self.t = 0.0;
        self.open(&p.timeline);
        if self.path.as_deref() == Some(p.timeline.as_path()) {
            self.browser.remember(&p.timeline);
            self.browser.open = false;
        }
    }
}

/// Editing the cover of the open project (not its timeline).
pub fn in_cover(app: &App) -> bool {
    app.browser.cover.as_ref().is_some_and(|c| app.path.as_deref() == Some(c.cover.as_path()))
}

/// The project the open scene is the timeline (or cover) of.
fn current_project(app: &App) -> Option<Project> {
    let path = app.path.as_ref()?;
    let p = Project::of(path)?;
    (path == &p.timeline || path == &p.cover).then_some(p)
}

/// Switch the stage to the project's cover (made from the template if it has none).
pub fn enter_cover(app: &mut App) -> bool {
    if in_cover(app) {
        return true;
    }
    let Some(p) = current_project(app) else {
        app.status = "covers belong to projects: open a project's timeline (⌘O)".into();
        return false;
    };
    if app.dirty {
        app.save();
        if app.dirty {
            return false;
        }
    }
    if !p.cover.is_file() {
        let c = project::cover_template(app.scene.width, app.scene.height, app.scene.fps, &p.name);
        if let Err(e) = c.save(&p.cover) {
            app.status = format!("cover: {e:#}");
            return false;
        }
    }
    let t = app.t;
    app.comp_trail.clear();
    app.open(&p.cover);
    app.pre = None;
    app.t = 0.0;
    app.browser.cover = Some(CoverMode { timeline: p.timeline.clone(), cover: p.cover.clone(), t });
    app.status = format!("editing the cover of {} (back: Timeline)", p.name);
    true
}

pub fn leave_cover(app: &mut App) {
    let Some(c) = app.browser.cover.take() else { return };
    if app.dirty {
        app.save();
        if app.dirty {
            app.browser.cover = Some(c);
            return;
        }
    }
    app.open(&c.timeline);
    app.pre = None;
    app.t = c.t.min(app.scene.duration);
}

/// Replace the cover's layers with the timeline's frame at the playhead.
pub fn cover_from_frame(app: &mut App) {
    let (timeline, t) = if in_cover(app) {
        let c = app.browser.cover.as_ref().unwrap();
        match Scene::load(&c.timeline) {
            Ok(s) => (s, c.t),
            Err(e) => {
                app.status = format!("cover from frame: {e:#}");
                return;
            }
        }
    } else {
        let s = app.scene.clone();
        let t = app.t;
        if !enter_cover(app) {
            return;
        }
        (s, t)
    };
    let mut cover = project::cover_from_frame(&timeline, t);
    cover.width = app.scene.width;
    cover.height = app.scene.height;
    app.history.undo.push(std::mem::replace(&mut app.scene, cover));
    app.history.redo.clear();
    app.pre = None;
    app.selected = None;
    app.rev += 1;
    app.dirty = true;
    app.t = 0.0;
    app.status = format!("cover from the timeline at {t:.2} s (⌘Z to undo)");
}

/// Render the cover at full size to renders/cutout/<name>_cover.png.
pub fn export_cover(app: &mut App) {
    let Some(p) = current_project(app) else {
        app.status = "export cover: open a project first".into();
        return;
    };
    let scene = if in_cover(app) {
        app.scene.clone()
    } else {
        match Scene::load(&p.cover) {
            Ok(s) => s,
            Err(_) => {
                app.status = "this project has no cover yet: open the Cover tab".into();
                return;
            }
        }
    };
    let out = p.cover_export_path();
    let root = app.assets.root.clone();
    let msg = Arc::new(Mutex::new(None));
    app.browser.cover_export = Some(msg.clone());
    app.status = format!("exporting cover to {}", app.rel(&out));
    std::thread::spawn(move || {
        let mut assets = cutout_core::Assets::new(root);
        let (img, _) = cutout_core::render_still(&scene, &mut assets, 0.0, 1.0);
        let r = std::fs::create_dir_all(out.parent().unwrap()).map_err(anyhow::Error::from).and_then(|_| img.save(&out).map_err(anyhow::Error::from));
        *msg.lock().unwrap() = Some(match r {
            Ok(()) => {
                let _ = std::process::Command::new("open").arg("-R").arg(&out).spawn();
                format!("exported cover {} ({}x{})", out.display(), img.width(), img.height())
            }
            Err(e) => format!("cover export failed: {e:#}"),
        });
    });
}

/// Per-frame bookkeeping (cover export results).
pub fn poll(app: &mut App, ctx: &egui::Context) {
    if let Some(m) = &app.browser.cover_export {
        let got = m.lock().unwrap().take();
        match got {
            Some(s) => {
                app.status = s;
                app.browser.cover_export = None;
            }
            None => ctx.request_repaint_after(std::time::Duration::from_millis(200)),
        }
    }
}

// ------------------------------------------------------------ toolbar

/// Timeline | Cover tabs and the cover menu, in the top bar.
pub fn toolbar(app: &mut App, ui: &mut egui::Ui) {
    let has_project = current_project(app).is_some();
    let cover = in_cover(app);
    ui.add_space(8.0);
    let tab = |ui: &mut egui::Ui, on: bool, icon: &str, label: &str, tip: &str, enabled: bool| {
        let col = if on { Color32::from_rgb(20, 16, 12) } else { T_DEFAULT };
        let b = egui::Button::new(RichText::new(format!("{icon} {label}")).size(12.0).color(col)).fill(if on { ACCENT } else { Color32::TRANSPARENT }).min_size(vec2(0.0, 22.0)).corner_radius(4.0);
        ui.add_enabled(enabled, b).on_hover_text(tip).clicked()
    };
    if tab(ui, !cover, ph::FILM_STRIP, "Timeline", "The project's timeline", cover) {
        leave_cover(app);
    }
    if tab(ui, cover, ph::IMAGE_SQUARE, "Cover", "The project's cover (cover.json): one frame, edited with the same tools", has_project && !cover) {
        enter_cover(app);
    }
    ui.menu_button(RichText::new(ph::CARET_DOWN).size(11.0).color(T_SUBDUED), |ui| {
        if ui.add_enabled(has_project, egui::Button::new(format!("{}  Cover from frame", ph::CAMERA))).on_hover_text("Copy what's on screen at the timeline's playhead into the cover (undoable)").clicked() {
            ui.close_menu();
            cover_from_frame(app);
        }
        if ui.add_enabled(has_project, egui::Button::new(format!("{}  Export cover…", ph::EXPORT))).on_hover_text("Full-size PNG next to the video export (renders/cutout/<name>_cover.png)").clicked() {
            ui.close_menu();
            export_cover(app);
        }
    })
    .response
    .on_hover_text("Cover actions");
}

// ------------------------------------------------------------ stage guide

/// Over the cover: Instagram crops covers to 3:4 in the profile grid (and 4:5
/// in the feed); shade what falls outside. Wide covers get YouTube's
/// duration badge corner.
pub fn cover_guide(p: &egui::Painter, r: Rect, canvas: (f32, f32)) {
    let (w, h) = canvas;
    let sy = r.height() / h.max(1.0);
    let shade = Color32::from_black_alpha(120);
    let line = Stroke::new(1.0f32, Color32::from_white_alpha(170));
    let label = |pos: egui::Pos2, align: egui::Align2, s: &str| {
        p.text(pos + vec2(1.0, 1.0), align, s, egui::FontId::proportional(11.0), Color32::from_black_alpha(200));
        p.text(pos, align, s, egui::FontId::proportional(11.0), Color32::from_white_alpha(220));
    };
    if h > w * 4.0 / 3.0 + 1.0 {
        let ch = w * 4.0 / 3.0 * sy;
        let top = r.center().y - ch / 2.0;
        let grid = Rect::from_min_size(pos2(r.min.x, top), vec2(r.width(), ch));
        p.rect_filled(Rect::from_min_max(r.min, pos2(r.max.x, grid.min.y)), 0.0, shade);
        p.rect_filled(Rect::from_min_max(pos2(r.min.x, grid.max.y), r.max), 0.0, shade);
        p.rect_stroke(grid, 0.0, line, egui::StrokeKind::Inside);
        label(grid.left_top() + vec2(6.0, 5.0), egui::Align2::LEFT_TOP, "profile grid 3:4");
        // the feed's 4:5
        let fh = w * 5.0 / 4.0 * sy;
        let feed = Rect::from_center_size(r.center(), vec2(r.width(), fh));
        let dash = Stroke::new(1.0f32, Color32::from_white_alpha(70));
        for y in [feed.min.y, feed.max.y] {
            let mut x = feed.min.x;
            while x < feed.max.x {
                p.line_segment([pos2(x, y), pos2((x + 6.0).min(feed.max.x), y)], dash);
                x += 11.0;
            }
        }
        label(pos2(feed.max.x - 6.0, feed.max.y - 4.0), egui::Align2::RIGHT_BOTTOM, "feed 4:5");
    } else if w > h * 1.3 {
        // YouTube's duration badge sits bottom right
        let s = r.width() / w.max(1.0);
        let badge = Rect::from_min_max(pos2(r.max.x - 150.0 * s, r.max.y - 80.0 * s), pos2(r.max.x - 14.0 * s, r.max.y - 14.0 * s));
        p.rect_filled(badge, 4.0, Color32::from_black_alpha(170));
        p.text(badge.center(), egui::Align2::CENTER_CENTER, "12:34", egui::FontId::proportional((34.0 * s).max(8.0)), Color32::WHITE);
    }
    label(pos2(r.center().x, r.min.y - 4.0), egui::Align2::CENTER_BOTTOM, "COVER");
}

// ------------------------------------------------------------ browser

fn matches(p: &Project, q: &str) -> bool {
    q.is_empty() || {
        let q = q.to_lowercase();
        p.name.to_lowercase().contains(&q) || p.slug().to_lowercase().contains(&q)
    }
}

enum Act {
    Open(Project),
    OpenCover(Project),
    Reveal(PathBuf),
}

/// One project card: the cover, its title, length and last change.
fn card(b: &mut Browser, ui: &mut egui::Ui, p: &Project, acts: &mut Vec<Act>) {
    let aspect = (p.width.max(1) as f32 / p.height.max(1) as f32).clamp(0.5, 1.9);
    let tw = (CARD_H * aspect).round();
    let (rect, resp) = ui.allocate_exact_size(vec2(tw, CARD_H + 38.0), Sense::click());
    let img = Rect::from_min_size(rect.min, vec2(tw, CARD_H));
    let painter = ui.painter_at(rect.expand(2.0));
    painter.rect_filled(img, 6.0, Color32::from_rgb(30, 34, 36));
    match b.thumb(ui.ctx(), p) {
        Some(Thumb::Tex(t)) => {
            // fit inside the card, centred
            let [w, h] = t.size();
            let k = (img.width() / w as f32).min(img.height() / h as f32);
            let r = Rect::from_center_size(img.center(), vec2(w as f32 * k, h as f32 * k));
            painter.image(t.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
        Some(Thumb::Failed(e)) => {
            painter.text(img.center(), egui::Align2::CENTER_CENTER, ph::IMAGE_BROKEN, egui::FontId::proportional(28.0), T_SUBDUED);
            let e = e.clone();
            if resp.hovered() {
                egui::show_tooltip_at_pointer(ui.ctx(), ui.layer_id(), egui::Id::new(("thumb_err", &p.dir)), |ui| {
                    ui.label(e);
                });
            }
        }
        _ => {
            painter.text(img.center(), egui::Align2::CENTER_CENTER, ph::HOURGLASS, egui::FontId::proportional(22.0), T_SUBDUED);
        }
    }
    if resp.hovered() {
        painter.rect_stroke(img, 6.0, Stroke::new(2.0f32, ACCENT), egui::StrokeKind::Outside);
    } else {
        painter.rect_stroke(img, 6.0, Stroke::new(1.0f32, Color32::from_rgb(45, 51, 54)), egui::StrokeKind::Inside);
    }
    let name = egui::text::LayoutJob::simple_singleline(p.name.clone(), egui::FontId::proportional(13.0), T_DEFAULT);
    let galley = ui.fonts(|f| f.layout_job(name));
    let clip = painter.with_clip_rect(Rect::from_min_size(pos2(rect.min.x, img.max.y), vec2(tw, 38.0)));
    clip.galley(pos2(rect.min.x + 2.0, img.max.y + 6.0), galley, T_DEFAULT);
    let meta = format!("{}  ·  {}{}", project::duration_label(p.duration), project::ago_label(p.modified), if p.has_cover() { "" } else { "  ·  no cover" });
    clip.text(pos2(rect.min.x + 2.0, img.max.y + 24.0), egui::Align2::LEFT_TOP, meta, egui::FontId::proportional(10.5), T_SUBDUED);
    let resp = resp.on_hover_text(format!("{}\n{}×{} · {} fps", p.dir.display(), p.width, p.height, p.fps));
    if resp.clicked() {
        acts.push(Act::Open(p.clone()));
    }
    resp.context_menu(|ui| {
        if ui.button(format!("{}  Open timeline", ph::FILM_STRIP)).clicked() {
            ui.close_menu();
            acts.push(Act::Open(p.clone()));
        }
        if ui.button(format!("{}  Edit cover", ph::IMAGE_SQUARE)).clicked() {
            ui.close_menu();
            acts.push(Act::OpenCover(p.clone()));
        }
        if ui.button(format!("{}  Show in Finder", ph::FOLDER_OPEN)).clicked() {
            ui.close_menu();
            acts.push(Act::Reveal(p.timeline.clone()));
        }
    });
}

fn section_header(ui: &mut egui::Ui, icon: &str, title: &str, sub: &str) {
    ui.label(RichText::new(format!("{icon}  {title}")).size(15.0).color(T_DEFAULT).strong());
    if !sub.is_empty() {
        ui.label(RichText::new(sub).size(11.0).color(T_SUBDUED));
    }
}

/// The browser, filling the window.
pub fn browser(app: &mut App, ctx: &egui::Context) {
    egui::Area::new(egui::Id::new("browser_update")).anchor(egui::Align2::RIGHT_BOTTOM, [-16.0, -16.0]).order(egui::Order::Foreground).show(ctx, |ui| crate::update::button(app, ui));
    let b = &mut app.browser;
    b.poll_scan();
    b.collect_thumbs(ctx);
    if b.scan.is_some() {
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
    }
    let can_close = app.path.is_some();
    let mut acts: Vec<Act> = vec![];
    let mut open_file = false;
    if can_close && !ctx.wants_keyboard_input() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape) || i.consume_key(egui::Modifiers::COMMAND, egui::Key::O)) {
        b.open = false;
    }
    let root = b.settings.root();

    egui::TopBottomPanel::top("projects_top")
        .exact_height(52.0)
        .frame(egui::Frame::new().fill(Color32::from_rgb(20, 24, 25)).inner_margin(egui::Margin::symmetric(18, 0)).stroke(Stroke::new(1.0f32, Color32::from_rgb(38, 43, 46))))
        .show(ctx, |ui| {
            ui.horizontal_centered(|ui| {
                ui.label(RichText::new("Projects").size(18.0).strong().color(Color32::WHITE));
                ui.add_space(14.0);
                let r = ui.add(egui::TextEdit::singleline(&mut b.search).hint_text(format!("{}  Search projects", ph::MAGNIFYING_GLASS)).desired_width(240.0));
                if b.groups.is_some() && b.search.is_empty() && !r.has_focus() && ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Text(_)))) && !ctx.wants_keyboard_input() {
                    r.request_focus();
                }
                ui.add_space(10.0);
                let shown = root.strip_prefix(home()).map_or(root.display().to_string(), |r| format!("~/{}", r.display()));
                if ui.button(format!("{}  {shown}", ph::FOLDER)).on_hover_text("The editing folder the browser looks through: click to change").clicked() {
                    if let Some(d) = rfd::FileDialog::new().set_directory(&root).pick_folder() {
                        b.settings.editing_root = Some(d);
                        b.settings.save();
                        b.groups = None;
                        b.rescan();
                    }
                }
                if ui.button(ph::ARROWS_CLOCKWISE).on_hover_text("Look again").clicked() {
                    b.rescan();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if can_close && ui.button(format!("{}  Back to editor", ph::X)).on_hover_text("Esc").clicked() {
                        b.open = false;
                    }
                    if ui.button(format!("{}  Open file…", ph::FILE)).on_hover_text("Open any scene JSON").clicked() {
                        open_file = true;
                    }
                    let nb = egui::Button::new(RichText::new(format!("{}  New project…", ph::PLUS)).color(Color32::from_rgb(20, 16, 12)).strong()).fill(ACCENT).corner_radius(4.0);
                    if ui.add(nb).on_hover_text("A self-contained project (a vlog): its own assets/, library, timeline and cover").clicked() {
                        b.new = Some(NewDialog { standalone: true, parent: root.clone(), name: String::new(), template: Template::Horizontal, error: None });
                    }
                });
            });
        });

    egui::CentralPanel::default().frame(egui::Frame::new().fill(Color32::from_rgb(16, 19, 20)).inner_margin(egui::Margin::symmetric(22, 14))).show(ctx, |ui| {
        let Some(groups) = b.groups.clone() else {
            ui.centered_and_justified(|ui| ui.label(RichText::new(format!("{}  Looking through {}…", ph::HOURGLASS, root.display())).color(T_SUBDUED)));
            return;
        };
        let q = b.search.trim().to_string();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(14.0, 10.0);
            // recent
            if q.is_empty() {
                let all: Vec<&Project> = groups.iter().flat_map(|g| g.projects.iter()).collect();
                let recent: Vec<Project> = b
                    .settings
                    .recent
                    .iter()
                    .filter_map(|r| all.iter().find(|p| std::fs::canonicalize(&p.timeline).ok().as_ref() == Some(r) || &p.timeline == r).map(|p| (*p).clone()))
                    .take(6)
                    .collect();
                if !recent.is_empty() {
                    section_header(ui, ph::CLOCK_COUNTER_CLOCKWISE, "Recent", "");
                    ui.horizontal_wrapped(|ui| {
                        for p in &recent {
                            card(b, ui, p, &mut acts);
                        }
                    });
                    ui.add_space(14.0);
                }
            }
            if groups.is_empty() {
                ui.label(RichText::new(format!("No projects in {} yet. A project is a folder with <name>.json (its timeline) or a project.json; drop a video here, or make one with New project…", root.display())).color(T_SUBDUED));
            }
            for g in &groups {
                let shown: Vec<&Project> = g.projects.iter().filter(|p| matches(p, &q)).collect();
                if shown.is_empty() {
                    continue;
                }
                ui.horizontal(|ui| {
                    let (icon, sub) = match g.kind {
                        GroupKind::Workspace => (ph::STACK, format!("{} projects · shared library", g.projects.len())),
                        GroupKind::Folder => (ph::FOLDER_SIMPLE, format!("{} standalone projects", g.projects.len())),
                    };
                    section_header(ui, icon, &g.name, &sub);
                    let tip = match g.kind {
                        GroupKind::Workspace => format!("A project in {} that shares its library and assets", g.projects_dir().display()),
                        GroupKind::Folder => format!("A self-contained project in {}", g.dir.display()),
                    };
                    if ui.button(format!("{}  New project…", ph::PLUS)).on_hover_text(tip).clicked() {
                        let first = g.projects.first().map(|p| if p.width >= p.height { Template::Horizontal } else { Template::Vertical });
                        b.new = Some(NewDialog { standalone: g.kind == GroupKind::Folder, parent: g.dir.clone(), name: String::new(), template: first.unwrap_or(Template::Vertical), error: None });
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    for p in shown {
                        card(b, ui, p, &mut acts);
                    }
                });
                ui.add_space(16.0);
            }
        });
    });

    new_dialog(app, ctx);
    if open_file {
        app.open_dialog();
        if app.path.is_some() {
            app.browser.open = false;
        }
    }
    for a in acts {
        match a {
            Act::Open(p) => app.open_project(&p),
            Act::OpenCover(p) => {
                app.open_project(&p);
                enter_cover(app);
            }
            Act::Reveal(f) => {
                let _ = std::process::Command::new("open").arg("-R").arg(f).spawn();
            }
        }
    }
    ctx.send_viewport_cmd(egui::ViewportCommand::Title("Cutout — Projects".into()));
}

fn new_dialog(app: &mut App, ctx: &egui::Context) {
    let Some(d) = &mut app.browser.new else { return };
    let mut close = false;
    let mut create = false;
    let title = if d.standalone { "New standalone project" } else { "New project" };
    egui::Window::new(title).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
        ui.set_width(380.0);
        let r = ui.add(egui::TextEdit::singleline(&mut d.name).hint_text("Name").desired_width(f32::INFINITY));
        if d.name.is_empty() {
            r.request_focus();
        }
        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            create = true;
        }
        ui.add_space(4.0);
        let (mut w, mut h) = d.template.size();
        egui::Grid::new("sizes").num_columns(3).spacing([6.0, 4.0]).show(ui, |ui| {
            for (k, (what, ratio, sw, sh)) in cutout_core::cut::SIZES.into_iter().enumerate() {
                if ui.add_sized([122.0, 38.0], egui::SelectableLabel::new((w, h) == (sw, sh), RichText::new(format!("{ratio}\n{what}")).size(11.5))).on_hover_text(format!("{sw}×{sh}")).clicked() {
                    (w, h) = (sw, sh);
                }
                if k % 3 == 2 {
                    ui.end_row();
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new("or any size").color(T_SUBDUED));
            ui.add(egui::DragValue::new(&mut w).range(16..=8192));
            ui.label("×");
            ui.add(egui::DragValue::new(&mut h).range(16..=8192));
        });
        d.template = Template::Custom(w & !1, h & !1);
        ui.add_space(4.0);
        let s = project::slug(if d.name.trim().is_empty() { "untitled" } else { &d.name });
        let dest = if d.standalone {
            d.parent.join(&s)
        } else {
            project::scenes_dir(&d.parent).unwrap_or_else(|| d.parent.clone()).join(&s)
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{}", dest.display())).size(10.5).color(T_SUBDUED));
            if d.standalone && ui.small_button("Change…").clicked() {
                if let Some(p) = rfd::FileDialog::new().set_directory(&d.parent).pick_folder() {
                    d.parent = p;
                }
            }
        });
        ui.label(
            RichText::new(if d.standalone {
                "Its own assets/ (footage, images, backdrops, sfx, music), library.json, timeline, captions and cover."
            } else {
                "Timeline, captions on its words, cover and inserts/; assets and parts come from the workspace."
            })
            .size(10.5)
            .color(T_SUBDUED),
        );
        if let Some(e) = &d.error {
            ui.colored_label(Color32::from_rgb(230, 110, 90), e);
        }
        ui.horizontal(|ui| {
            if ui.add_enabled(!d.name.trim().is_empty(), egui::Button::new(RichText::new("Create").strong())).clicked() {
                create = true;
            }
            if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                close = true;
            }
        });
    });
    if create && !d.name.trim().is_empty() {
        let name = d.name.trim().to_string();
        let r = if d.standalone { project::new_standalone(&d.parent, &name, d.template) } else { project::new_project(&d.parent, &name, d.template) };
        match r {
            Ok(p) => {
                app.browser.new = None;
                app.browser.rescan();
                app.open_project(&p);
                app.status = format!("made {}", p.dir.display());
            }
            Err(e) => d.error = Some(format!("{e:#}")),
        }
    } else if close {
        app.browser.new = None;
    }
}
