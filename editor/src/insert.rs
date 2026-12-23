//! The Insert panel (⌘I): build a scene by picking things. Media shelves
//! and parts come from the project's library.json (core::library), so the
//! same editor serves reels, game videos and vlogs with their own
//! libraries; effects are presets built into the editor (core::effects).
//! Click inserts at the playhead on a new track above the selection; drag
//! onto the stage (or the timeline) does the same, and on the stage puts
//! sprites where they're dropped.

use crate::timeline::{T_DEFAULT, T_SUBDUED};
use crate::{App, ACCENT};
use cutout_core::library::{self, human_size, InsertMode, Inserted, Library, MediaItem, MediaKind, Placement};
use cutout_core::parts::{self, Choice, ParamKind, Part, Values};
use eframe::egui::{self, pos2, vec2, Color32, Rect, RichText, Sense, Stroke};
use egui_phosphor::regular as ph;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

const THUMB_PX: u32 = 160;
const TILE: f32 = 86.0;

#[derive(Clone, Copy, PartialEq, Default)]
enum Tab {
    #[default]
    Media,
    Parts,
    Effects,
}

/// What's being dragged out of the panel.
#[derive(Clone)]
enum Drag {
    Media(MediaItem, Option<InsertMode>),
    Part(PathBuf),
}

struct PartEntry {
    path: PathBuf,
    folder: usize,
    part: Result<Part, String>,
}

struct Form {
    path: PathBuf,
    part: Part,
    values: Values,
}

#[derive(Default)]
pub struct InsertState {
    pub open: bool,
    tab: Tab,
    lib: Option<Library>,
    lib_key: Option<(Option<PathBuf>, PathBuf, Option<SystemTime>)>,
    shelf: usize,
    search: String,
    /// By date (newest last), and only this month ("2026-07").
    by_date: bool,
    month: Option<String>,
    items: Option<(usize, Vec<MediaItem>)>,
    parts: Vec<PartEntry>,
    form: Option<Form>,
    save_name: Option<String>,
    last_scan: Option<Instant>,
    panel: Option<Rect>,
    thumbs: Option<Thumbs>,
}

// ---------------------------------------------------------------- thumbnails

enum Thumb {
    Pending,
    Ready(egui::TextureHandle),
    Failed,
}

/// Thumbnails decoded on a few worker threads, newest request first (the
/// tiles on screen), kept in memory as textures.
struct Thumbs {
    map: HashMap<PathBuf, Thumb>,
    jobs: Arc<(Mutex<Vec<(PathBuf, MediaKind)>>, Condvar)>,
    done: Receiver<(PathBuf, Option<egui::ColorImage>)>,
}

impl Thumbs {
    fn new(ctx: &egui::Context) -> Thumbs {
        let jobs: Arc<(Mutex<Vec<(PathBuf, MediaKind)>>, Condvar)> = Default::default();
        let (tx, done) = channel();
        for _ in 0..3 {
            let (jobs, tx, ctx): (_, Sender<_>, _) = (jobs.clone(), tx.clone(), ctx.clone());
            std::thread::spawn(move || loop {
                let (p, kind) = {
                    let (m, cv) = &*jobs;
                    let mut q = m.lock().unwrap();
                    while q.is_empty() {
                        q = cv.wait(q).unwrap();
                    }
                    q.pop().unwrap()
                };
                let img = make_thumb(&p, kind);
                if tx.send((p, img)).is_err() {
                    return;
                }
                ctx.request_repaint();
            });
        }
        Thumbs { map: HashMap::new(), jobs, done }
    }

    fn get(&mut self, ctx: &egui::Context, p: &Path, kind: MediaKind) -> Option<egui::TextureHandle> {
        while let Ok((path, img)) = self.done.try_recv() {
            let slot = match img {
                Some(img) => Thumb::Ready(ctx.load_texture(format!("thumb:{}", path.display()), img, egui::TextureOptions::LINEAR)),
                None => Thumb::Failed,
            };
            self.map.insert(path, slot);
        }
        match self.map.get(p) {
            Some(Thumb::Ready(t)) => Some(t.clone()),
            Some(_) => None,
            None => {
                self.map.insert(p.to_path_buf(), Thumb::Pending);
                let (m, cv) = &*self.jobs;
                m.lock().unwrap().push((p.to_path_buf(), kind));
                cv.notify_one();
                None
            }
        }
    }

    fn failed(&self, p: &Path) -> bool {
        matches!(self.map.get(p), Some(Thumb::Failed))
    }
}

fn make_thumb(p: &Path, kind: MediaKind) -> Option<egui::ColorImage> {
    let img = match kind {
        MediaKind::Image => cutout_core::probe::open_image(p).ok()?.thumbnail(THUMB_PX, THUMB_PX).to_rgba8(),
        MediaKind::Audio => crate::cover::extract(p)?,
        MediaKind::Video => {
            let mut vf = format!("scale={THUMB_PX}:{THUMB_PX}:force_original_aspect_ratio=decrease");
            if let Some(f) = cutout_core::probe::media(p).ok().and_then(|m| m.color_filter()) {
                vf += &format!(",{f}");
            }
            let grab = |ss: Option<&str>| {
                let mut c = std::process::Command::new("ffmpeg");
                c.args(["-v", "error", "-nostdin"]);
                if let Some(ss) = ss {
                    c.args(["-ss", ss]);
                }
                c.arg("-i").arg(p).args(["-frames:v", "1", "-vf", &vf, "-f", "image2pipe", "-vcodec", "png", "pipe:1"]);
                c.stderr(std::process::Stdio::null()).output().ok().filter(|o| !o.stdout.is_empty()).and_then(|o| image::load_from_memory(&o.stdout).ok())
            };
            grab(Some("0.5")).or_else(|| grab(None))?.to_rgba8()
        }
    };
    Some(crate::cover::to_color_image(&img, THUMB_PX))
}

// ---------------------------------------------------------------- icons

/// A Phosphor glyph by name (library and part files name their icons).
pub fn icon(name: Option<&str>, fallback: &'static str) -> &'static str {
    let Some(n) = name else { return fallback };
    match n.trim().to_lowercase().replace('_', "-").as_str() {
        "image" => ph::IMAGE,
        "images" => ph::IMAGES,
        "image-square" => ph::IMAGE_SQUARE,
        "mountains" => ph::MOUNTAINS,
        "file-text" => ph::FILE_TEXT,
        "cards" => ph::CARDS,
        "robot" => ph::ROBOT,
        "user" => ph::USER,
        "person" => ph::PERSON,
        "smiley" => ph::SMILEY,
        "seal" => ph::SEAL,
        "hand-pointing" => ph::HAND_POINTING,
        "game-controller" => ph::GAME_CONTROLLER,
        "cube" => ph::CUBE,
        "sword" => ph::SWORD,
        "tree" => ph::TREE,
        "globe" => ph::GLOBE,
        "map-trifold" | "map" => ph::MAP_TRIFOLD,
        "camera" => ph::CAMERA,
        "video-camera" => ph::VIDEO_CAMERA,
        "film-strip" => ph::FILM_STRIP,
        "film-reel" => ph::FILM_REEL,
        "paint-brush" => ph::PAINT_BRUSH,
        "books" => ph::BOOKS,
        "music-notes" => ph::MUSIC_NOTES,
        "music-note" => ph::MUSIC_NOTE,
        "speaker-high" => ph::SPEAKER_HIGH,
        "waveform" => ph::WAVEFORM,
        "microphone" => ph::MICROPHONE,
        "lightning" => ph::LIGHTNING,
        "sparkle" => ph::SPARKLE,
        "star" => ph::STAR,
        "heart" => ph::HEART,
        "fire" => ph::FIRE,
        "cloud" => ph::CLOUD,
        "folder" => ph::FOLDER,
        "puzzle-piece" => ph::PUZZLE_PIECE,
        "chat-circle" => ph::CHAT_CIRCLE,
        "chat-circle-text" => ph::CHAT_CIRCLE_TEXT,
        "chat-teardrop-dots" => ph::CHAT_TEARDROP_DOTS,
        "identification-badge" => ph::IDENTIFICATION_BADGE,
        "tag" => ph::TAG,
        "stamp" => ph::STAMP,
        "subtitles" => ph::SUBTITLES,
        "text-t" => ph::TEXT_T,
        "text-align-left" => ph::TEXT_ALIGN_LEFT,
        "highlighter" => ph::HIGHLIGHTER,
        "shapes" => ph::SHAPES,
        "magic-wand" => ph::MAGIC_WAND,
        _ => fallback,
    }
}

fn effect_icon(id: &str) -> &'static str {
    match id {
        "flash_red" => ph::LIGHTNING,
        "drain_grey" => ph::DROP_HALF,
        "punch_in" => ph::MAGNIFYING_GLASS_PLUS,
        "pop_in" => ph::ARROWS_OUT_SIMPLE,
        "drop_in" => ph::ARROW_FAT_DOWN,
        "slide_left" => ph::ARROW_FAT_RIGHT,
        "slide_right" => ph::ARROW_FAT_LEFT,
        "fade_in" => ph::CIRCLE_HALF,
        "fade_out" => ph::CIRCLE_DASHED,
        "shake" => ph::VIBRATE,
        "wobble" => ph::WAVE_SINE,
        "typewriter" => ph::KEYBOARD,
        "flip_in" => ph::CARDS,
        "highlight_sweep" => ph::HIGHLIGHTER,
        _ => ph::MAGIC_WAND,
    }
}

fn kind_icon(k: MediaKind) -> &'static str {
    match k {
        MediaKind::Image => ph::IMAGE,
        MediaKind::Video => ph::FILM_STRIP,
        MediaKind::Audio => ph::WAVEFORM,
    }
}

// ---------------------------------------------------------------- library

fn refresh(app: &mut App) {
    let root = app.assets.root.clone();
    // look at the disk every 2 s at most (and right away for a new scene)
    let st = &app.insert;
    let same = st.lib_key.as_ref().is_some_and(|k| k.0 == app.path && k.1 == root);
    if same && st.last_scan.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
        return;
    }
    let file = Library::locate(app.path.as_deref(), &root);
    let mt = file.as_ref().and_then(|f| std::fs::metadata(f).and_then(|m| m.modified()).ok());
    let key = (app.path.clone(), root.clone(), mt);
    let st = &mut app.insert;
    let rescan = st.last_scan.map_or(true, |t| t.elapsed() > Duration::from_secs(2));
    if st.lib_key.as_ref() != Some(&key) {
        st.lib = Some(Library::find(app.path.as_deref(), &root));
        st.lib_key = Some(key);
        st.shelf = st.shelf.min(st.lib.as_ref().map_or(0, |l| l.shelves.len().saturating_sub(1)));
        st.items = None;
        st.last_scan = None;
    } else if !rescan {
        return;
    }
    st.last_scan = Some(Instant::now());
    let Some(lib) = &st.lib else { return };
    if let Some(sh) = lib.shelves.get(st.shelf) {
        st.items = Some((st.shelf, lib.items(sh)));
    }
    let mut parts = vec![];
    for (fi, f) in lib.parts.iter().enumerate() {
        for p in lib.part_files(f) {
            let part = Part::load(&p).map_err(|e| format!("{e:#}"));
            parts.push(PartEntry { path: p, folder: fi, part });
        }
    }
    st.parts = parts;
}

/// Where a click or drop lands: the playhead, above the selection, next to
/// it (or at the drop point).
fn placement(app: &App, drop: Option<[f32; 2]>) -> Placement {
    let t = app.quantize(app.t);
    let above = app.selected.filter(|&i| i < app.scene.layers.len()).map(|i| app.scene.track_of(i));
    let sel_pos = app.selected.and_then(|i| app.scene.layers.get(i)).map(|l| l.transform.position.eval(t));
    Placement { t, above, near: drop.or(sel_pos), exact: drop.is_some() }
}

fn insert_media(app: &mut App, item: &MediaItem, mode: Option<InsertMode>, drop: Option<[f32; 2]>) {
    let place = placement(app, drop);
    let root = app.assets.root.clone();
    let mode = InsertMode::for_kind(mode, item.kind);
    match library::insert_media(&mut app.scene, &root, &item.rel, Some(mode), &place) {
        Ok(Inserted::Layer(i)) => {
            app.tl.sel.clear();
            app.tl.curve = None;
            app.selected = Some(i);
            app.tl.clips = vec![i];
            app.status = format!("inserted {} ({}) at {:.2} s", item.name(), mode.label(), place.t);
            app.edited();
        }
        Ok(Inserted::Sound(i)) => {
            app.tl.sound = Some(i);
            app.status = format!("sound {} at {:.2} s", item.name(), place.t);
            app.edited();
        }
        Ok(Inserted::Music) => {
            app.status = format!("music is now {}", item.name());
            app.edited();
        }
        Ok(Inserted::Audio) => {
            app.status = format!("scene audio is now {}", item.name());
            app.edited();
        }
        Err(e) => app.status = format!("insert: {e:#}"),
    }
}

fn open_form(app: &mut App, path: &Path) {
    match Part::load(path) {
        Ok(part) => {
            let values = part.defaults();
            if part.params.is_empty() {
                // nothing to ask
                let form = Form { path: path.to_path_buf(), part, values };
                insert_part(app, &form);
            } else {
                // a choice's `set` fills in params it names (picking Meta names the chip Llama)
                let mut values = values;
                apply_choice_sets(&part, &mut values);
                app.insert.form = Some(Form { path: path.to_path_buf(), part, values });
            }
        }
        Err(e) => app.status = format!("{e:#}"),
    }
}

fn apply_choice_sets(part: &Part, values: &mut Values) {
    for p in part.params.iter().filter(|p| p.kind == ParamKind::Choice) {
        let cur = values.get(&p.key).and_then(|v| v.as_str()).map(|s| s.to_string());
        if let Some(Choice::Full { set, .. }) = p.choices.iter().find(|c| Some(c.value()) == cur.as_deref()) {
            for (k, v) in set {
                if part.param(k).is_some() {
                    values.insert(k.clone(), v.clone());
                }
            }
        }
    }
}

fn insert_part(app: &mut App, form: &Form) {
    let place = placement(app, None);
    let root = app.assets.root.clone();
    match parts::insert_part(&mut app.scene, &root, &form.part, &form.values, &place) {
        Ok(idx) => {
            app.tl.sel.clear();
            app.tl.curve = None;
            app.selected = idx.last().copied();
            app.tl.clips = idx.clone();
            app.status = format!("inserted {} at {:.2} s ({} layer{})", form.part.name, place.t, idx.len(), if idx.len() == 1 { "" } else { "s" });
            app.edited();
        }
        Err(e) => app.status = format!("{e:#}"),
    }
}

fn apply_effect(app: &mut App, id: &str) {
    let mut clips = app.tl.clips.clone();
    if clips.is_empty() {
        clips.extend(app.selected);
    }
    let t = app.quantize(app.t);
    let mut errs = vec![];
    let mut done = 0;
    for &i in &clips {
        match cutout_core::effects::apply(&mut app.scene, i, id, t) {
            Ok(()) => done += 1,
            Err(e) => errs.push(e),
        }
    }
    let label = cutout_core::effects::find(id).map_or(id, |e| e.label);
    if done > 0 {
        app.edited();
    }
    app.status = match (done, errs.first()) {
        (0, Some(e)) => e.clone(),
        (_, Some(e)) => format!("{label} on {done} clip(s); {e}"),
        _ => format!("{label} on {done} clip{} at {t:.2} s", if done == 1 { "" } else { "s" }),
    };
}

// ---------------------------------------------------------------- panel

pub fn panel(app: &mut App, ctx: &egui::Context) {
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::I)) {
        app.insert.open ^= true;
    }
    if app.insert.thumbs.is_none() {
        app.insert.thumbs = Some(Thumbs::new(ctx));
    }
    form_window(app, ctx);
    if !app.insert.open {
        app.insert.panel = None;
        return;
    }
    refresh(app);
    let r = egui::SidePanel::left("insert")
        .resizable(true)
        .default_width(292.0)
        .min_width(230.0)
        .frame(egui::Frame::new().fill(Color32::from_rgb(20, 24, 25)).inner_margin(egui::Margin::symmetric(8, 6)).stroke(Stroke::new(1.0f32, Color32::from_rgb(38, 43, 46))))
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(ph::PLUS_SQUARE).size(17.0).color(T_DEFAULT));
                ui.label(RichText::new("Insert").size(15.0).color(Color32::WHITE));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(egui::Button::new(RichText::new(ph::X).size(12.0)).frame(false)).on_hover_text("Close (⌘I)").clicked() {
                        app.insert.open = false;
                    }
                    let lib = app.insert.lib.as_ref().and_then(|l| l.file.clone());
                    let tip = match &lib {
                        Some(f) => format!("Library: {}\nClick to show it in Finder", app.rel(f)),
                        None => "No library.json for this project: one shelf per media folder under assets/".into(),
                    };
                    if ui.add(egui::Button::new(RichText::new(ph::BOOKS).size(13.0).color(T_SUBDUED)).frame(false)).on_hover_text(tip).clicked() {
                        if let Some(f) = lib {
                            let _ = std::process::Command::new("open").arg("-R").arg(f).spawn();
                        }
                    }
                });
            });
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                for (t, icon, name, tip) in [
                    (Tab::Media, ph::IMAGES, "Media", "Images, video and audio from the project's shelves"),
                    (Tab::Parts, ph::PUZZLE_PIECE, "Parts", "Ready-made pieces (bubbles, chips, lower thirds) with a few settings"),
                    (Tab::Effects, ph::MAGIC_WAND, "Effects", "Moves and looks added to the selected clips at the playhead"),
                ] {
                    let on = app.insert.tab == t;
                    let txt = RichText::new(format!("{icon}  {name}")).size(12.0).color(if on { Color32::WHITE } else { T_SUBDUED });
                    if ui.add(egui::Button::new(txt).fill(if on { Color32::from_rgb(45, 51, 54) } else { Color32::TRANSPARENT })).on_hover_text(tip).clicked() {
                        app.insert.tab = t;
                    }
                }
            });
            ui.add_space(4.0);
            match app.insert.tab {
                Tab::Media => media_tab(app, ui),
                Tab::Parts => parts_tab(app, ui),
                Tab::Effects => effects_tab(app, ui),
            }
        });
    app.insert.panel = Some(r.response.rect);
}

fn media_tab(app: &mut App, ui: &mut egui::Ui) {
    let Some(lib) = app.insert.lib.clone() else { return };
    if lib.shelves.is_empty() {
        ui.label(RichText::new("No media folders found. Add shelves to a library.json in the project.").color(T_SUBDUED).size(11.5));
        return;
    }
    egui::ScrollArea::vertical().id_salt("shelves").max_height(170.0).auto_shrink([false, true]).show(ui, |ui| {
        for (i, sh) in lib.shelves.iter().enumerate() {
            let on = app.insert.shelf == i;
            let fallback = match sh.insert {
                Some(InsertMode::Music) => ph::MUSIC_NOTES,
                Some(InsertMode::Sound) => ph::SPEAKER_HIGH,
                _ => ph::FOLDER,
            };
            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::click());
            let p = ui.painter();
            if on {
                p.rect_filled(r, 4.0, Color32::from_rgb(150, 84, 34));
            } else if resp.hovered() {
                p.rect_filled(r, 4.0, Color32::from_rgb(38, 43, 46));
            }
            p.text(pos2(r.min.x + 8.0, r.center().y), egui::Align2::LEFT_CENTER, icon(sh.icon.as_deref(), fallback), egui::FontId::proportional(14.0), if on { Color32::WHITE } else { T_DEFAULT });
            p.text(pos2(r.min.x + 30.0, r.center().y), egui::Align2::LEFT_CENTER, &sh.name, egui::FontId::proportional(12.0), if on { Color32::WHITE } else { T_DEFAULT });
            let mode = sh.insert.map_or("by type", |m| m.label());
            p.text(pos2(r.max.x - 6.0, r.center().y), egui::Align2::RIGHT_CENTER, mode, egui::FontId::proportional(10.0), if on { Color32::from_rgb(255, 220, 190) } else { T_SUBDUED });
            let resp = resp.on_hover_text(format!("{}\nClick an item to insert it as {mode}", sh.dir));
            if resp.clicked() && !on {
                app.insert.shelf = i;
                app.insert.items = None;
                app.insert.last_scan = None;
            }
        }
    });
    if app.insert.items.as_ref().map_or(true, |(s, _)| *s != app.insert.shelf) {
        app.insert.last_scan = None;
        refresh(app);
    }
    ui.add_space(4.0);
    let shelf = lib.shelves[app.insert.shelf.min(lib.shelves.len() - 1)].clone();
    ui.horizontal(|ui| {
        ui.label(RichText::new(ph::MAGNIFYING_GLASS).color(T_SUBDUED));
        ui.add(egui::TextEdit::singleline(&mut app.insert.search).hint_text(format!("Search {}", shelf.name)).desired_width(f32::INFINITY));
    });
    let months: std::collections::BTreeSet<String> = app.insert.items.as_ref().map_or(Default::default(), |(_, v)| v.iter().map(|i| i.date.month()).collect());
    if app.insert.month.as_ref().is_some_and(|m| !months.contains(m)) {
        app.insert.month = None;
    }
    ui.horizontal(|ui| {
        for (on, name, tip) in [(false, "Name", "Sort by name"), (true, "Date", "Sort by the date in the name, else the date the file changed")] {
            if ui.selectable_label(app.insert.by_date == on, RichText::new(name).size(11.5)).on_hover_text(tip).clicked() {
                app.insert.by_date = on;
            }
        }
        let shown = |m: &str| {
            let n: usize = m[5..].parse().unwrap_or(1);
            format!("{} {}", ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][(n - 1).min(11)], &m[..4])
        };
        let now = app.insert.month.as_deref().map_or("All months".to_string(), shown);
        egui::ComboBox::from_id_salt("month").selected_text(RichText::new(now).size(11.5)).show_ui(ui, |ui| {
            ui.selectable_value(&mut app.insert.month, None, "All months");
            for m in &months {
                ui.selectable_value(&mut app.insert.month, Some(m.clone()), shown(m));
            }
        });
    });
    ui.add_space(4.0);
    let q = app.insert.search.to_lowercase();
    let month = app.insert.month.clone();
    let mut items: Vec<MediaItem> = app.insert.items.as_ref().map_or(vec![], |(_, v)| {
        v.iter().filter(|it| (q.is_empty() || it.rel.to_lowercase().contains(&q)) && month.as_ref().is_none_or(|m| it.date.month() == *m)).cloned().collect()
    });
    if app.insert.by_date {
        items.sort_by_key(|i| i.date);
    }
    if items.is_empty() {
        ui.label(RichText::new(if q.is_empty() && month.is_none() { "Nothing on this shelf." } else { "No matches." }).color(T_SUBDUED).size(11.5));
        return;
    }
    let cols = ((ui.available_width() + 6.0) / (TILE + 6.0)).floor().max(1.0) as usize;
    let mut clicked: Option<MediaItem> = None;
    egui::ScrollArea::vertical().id_salt("media_grid").drag_to_scroll(false).auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        for row in items.chunks(cols) {
            ui.horizontal(|ui| {
                for it in row {
                    if tile(app, ui, it, shelf.insert) {
                        clicked = Some(it.clone());
                    }
                }
            });
        }
    });
    if let Some(it) = clicked {
        insert_media(app, &it, shelf.insert, None);
    }
}

/// One thumbnail tile. True when clicked.
fn tile(app: &mut App, ui: &mut egui::Ui, it: &MediaItem, mode: Option<InsertMode>) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(TILE, TILE + 16.0), Sense::click_and_drag());
    let visible = ui.is_rect_visible(r);
    let ctx = ui.ctx().clone();
    let img_r = Rect::from_min_size(r.min, vec2(TILE, TILE));
    if visible {
        let p = ui.painter();
        p.rect_filled(img_r, 4.0, Color32::from_rgb(12, 14, 15));
        let thumbs = app.insert.thumbs.as_mut().unwrap();
        match thumbs.get(&ctx, &it.abs, it.kind) {
            Some(t) => {
                let [w, h] = t.size();
                let k = (TILE - 6.0) / (w.max(h) as f32);
                let sz = vec2(w as f32 * k, h as f32 * k);
                p.image(t.id(), Rect::from_center_size(img_r.center(), sz), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            }
            None if it.kind == MediaKind::Audio && thumbs.failed(&it.abs) => {
                let c = crate::cover::name_color(&it.stem());
                p.rect_filled(img_r.shrink(10.0), 4.0, c.gamma_multiply(0.6));
                p.text(img_r.center(), egui::Align2::CENTER_CENTER, ph::WAVEFORM, egui::FontId::proportional(30.0), Color32::from_white_alpha(220));
            }
            None => {
                let glyph = if thumbs.failed(&it.abs) { ph::IMAGE_BROKEN } else { kind_icon(it.kind) };
                p.text(img_r.center(), egui::Align2::CENTER_CENTER, glyph, egui::FontId::proportional(22.0), T_SUBDUED);
            }
        }
        if it.kind == MediaKind::Video {
            p.text(img_r.left_bottom() + vec2(4.0, -3.0), egui::Align2::LEFT_BOTTOM, ph::FILM_STRIP, egui::FontId::proportional(11.0), Color32::from_white_alpha(200));
        }
        if resp.hovered() {
            p.rect_stroke(img_r, 4.0, Stroke::new(1.5f32, ACCENT), egui::StrokeKind::Inside);
        }
        // "2026-07-17_1530_dinner" is cut off after the date: "7/17 dinner"
        let stem = it.stem();
        let name = match stem.strip_prefix(&format!("{}_", it.date.prefix())) {
            Some(rest) => format!("{}/{} {rest}", it.date.ymd().1, it.date.ymd().2),
            None => stem,
        };
        let font = egui::FontId::proportional(10.5);
        let galley = p.layout(name, font, if resp.hovered() { Color32::WHITE } else { T_SUBDUED }, TILE);
        let clip = p.with_clip_rect(Rect::from_min_max(pos2(r.min.x, img_r.max.y), r.max));
        clip.galley(pos2(r.min.x + ((TILE - galley.size().x) / 2.0).max(0.0), img_r.max.y + 2.0), galley, Color32::WHITE);
    }
    let m = InsertMode::for_kind(mode, it.kind);
    let resp = resp.on_hover_text(format!("{}\n{} · {}\nClick: insert as {} at the playhead\nDrag onto the stage or timeline", it.name(), human_size(it.bytes), it.kind.label(), m.label()));
    if resp.drag_started() {
        egui::DragAndDrop::set_payload(&ctx, Drag::Media(it.clone(), mode));
    }
    resp.clicked()
}

fn parts_tab(app: &mut App, ui: &mut egui::Ui) {
    let Some(lib) = app.insert.lib.clone() else { return };
    let n_sel = if app.tl.clips.is_empty() { app.selected.iter().count() } else { app.tl.clips.len() };
    // save the selection as a part
    match app.insert.save_name.clone() {
        None => {
            let b = egui::Button::new(RichText::new(format!("{}  Save selection as part…", ph::FLOPPY_DISK)).size(12.0));
            let tip = format!("Keep the selected clips as a part (times relative to the first; text becomes a setting) in {}", app.rel(&lib.save_dir(app.path.as_ref().and_then(|p| p.parent()))));
            if ui.add_enabled(n_sel > 0, b).on_hover_text(&tip).on_disabled_hover_text("Select one or more clips first (shift-click for several)").clicked() {
                let base = app.selected.and_then(|i| app.scene.layers.get(i)).map_or("part".to_string(), |l| l.group.clone().unwrap_or(l.id.replace('_', " ")));
                app.insert.save_name = Some(base);
            }
        }
        Some(mut name) => {
            let mut done = false;
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut name).hint_text("Part name").desired_width(ui.available_width() - 70.0));
                r.request_focus();
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.button(ph::CHECK).on_hover_text("Save").clicked() || enter {
                    done = true;
                }
                if ui.button(ph::X).on_hover_text("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    app.insert.save_name = None;
                }
            });
            if app.insert.save_name.is_some() {
                app.insert.save_name = Some(name.clone());
            }
            if done && !name.trim().is_empty() {
                let mut clips = app.tl.clips.clone();
                if clips.is_empty() {
                    clips.extend(app.selected);
                }
                let dir = lib.save_dir(app.path.as_ref().and_then(|p| p.parent()));
                let res = parts::part_from_layers(&app.scene, &clips, &name).and_then(|p| {
                    let path = parts::new_part_path(&dir, &name);
                    p.save(&path).map(|_| path)
                });
                app.status = match res {
                    Ok(p) => format!("saved part {}", app.rel(&p)),
                    Err(e) => format!("save part: {e:#}"),
                };
                app.insert.save_name = None;
                app.insert.last_scan = None;
                refresh(app);
            }
        }
    }
    ui.add_space(6.0);
    if lib.parts.is_empty() {
        ui.label(RichText::new("No part folders: add \"parts\": [{\"name\", \"dir\"}] to the project's library.json.").color(T_SUBDUED).size(11.5));
        return;
    }
    let mut open: Option<PathBuf> = None;
    egui::ScrollArea::vertical().id_salt("parts").drag_to_scroll(false).auto_shrink([false, false]).show(ui, |ui| {
        for (fi, f) in lib.parts.iter().enumerate() {
            ui.label(RichText::new(format!("{}  {}", icon(f.icon.as_deref(), ph::FOLDER), f.name)).size(11.5).color(T_SUBDUED));
            for e in app.insert.parts.iter().filter(|e| e.folder == fi) {
                match &e.part {
                    Ok(part) => {
                        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click_and_drag());
                        let p = ui.painter();
                        if resp.hovered() {
                            p.rect_filled(r, 4.0, Color32::from_rgb(38, 43, 46));
                        }
                        p.text(pos2(r.min.x + 16.0, r.center().y), egui::Align2::CENTER_CENTER, icon(part.icon.as_deref(), ph::PUZZLE_PIECE), egui::FontId::proportional(18.0), T_DEFAULT);
                        p.text(pos2(r.min.x + 34.0, r.min.y + 12.0), egui::Align2::LEFT_CENTER, &part.name, egui::FontId::proportional(12.5), Color32::WHITE);
                        let clip = p.with_clip_rect(r.shrink(2.0));
                        let galley = clip.layout_no_wrap(part.description.clone(), egui::FontId::proportional(10.5), T_SUBDUED);
                        clip.galley(pos2(r.min.x + 34.0, r.min.y + 21.0), galley, T_SUBDUED);
                        let settings: Vec<&str> = part.params.iter().map(|p| p.label()).collect();
                        let tip = format!("{}\n{}{}\nClick or drag onto the stage to insert at the playhead", part.name, part.description, if settings.is_empty() { String::new() } else { format!("\nSettings: {}", settings.join(", ")) });
                        let resp = resp.on_hover_text(tip);
                        if resp.drag_started() {
                            egui::DragAndDrop::set_payload(ui.ctx(), Drag::Part(e.path.clone()));
                        }
                        if resp.clicked() {
                            open = Some(e.path.clone());
                        }
                    }
                    Err(err) => {
                        ui.label(RichText::new(format!("{}  {}", ph::WARNING, e.path.file_name().map_or(String::new(), |n| n.to_string_lossy().to_string()))).color(Color32::from_rgb(240, 120, 100)).size(11.5)).on_hover_text(err);
                    }
                }
            }
            ui.add_space(6.0);
        }
    });
    if let Some(p) = open {
        open_form(app, &p);
    }
}

fn effects_tab(app: &mut App, ui: &mut egui::Ui) {
    let n = if app.tl.clips.is_empty() { app.selected.iter().count() } else { app.tl.clips.len() };
    let hint = if n == 0 { "Select a clip, put the playhead where the move should start, then pick an effect.".to_string() } else { format!("Adds keys to {n} selected clip{} from the playhead ({:.2} s). ⌘Z undoes it.", if n == 1 { "" } else { "s" }, app.t) };
    ui.label(RichText::new(hint).color(T_SUBDUED).size(11.0));
    ui.add_space(4.0);
    let mut pick = None;
    egui::ScrollArea::vertical().id_salt("effects").auto_shrink([false, false]).show(ui, |ui| {
        for e in cutout_core::effects::EFFECTS {
            let b = egui::Button::new(RichText::new(format!("{}   {}", effect_icon(e.id), e.label)).size(12.5)).min_size(vec2(ui.available_width(), 26.0));
            let r = ui.add_enabled(n > 0, b).on_hover_text(e.tip).on_disabled_hover_text(format!("{}\n(select a clip first)", e.tip));
            if r.clicked() {
                pick = Some(e.id);
            }
        }
    });
    if let Some(id) = pick {
        apply_effect(app, id);
    }
}

fn form_window(app: &mut App, ctx: &egui::Context) {
    let Some(mut form) = app.insert.form.take() else { return };
    let mut keep = true;
    let mut go = false;
    let root = app.assets.root.clone();
    let title = format!("{}  {}", icon(form.part.icon.as_deref(), ph::PUZZLE_PIECE), form.part.name);
    egui::Window::new(title).id(egui::Id::new("part_form")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_TOP, [0.0, 60.0]).show(ctx, |ui| {
        ui.set_width(360.0);
        if !form.part.description.is_empty() {
            ui.label(RichText::new(&form.part.description).size(11.0).color(T_SUBDUED));
            ui.add_space(4.0);
        }
        let params = form.part.params.clone();
        let mut changed_choice = false;
        egui::Grid::new("part_params").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
            for p in &params {
                ui.label(RichText::new(p.label()).color(T_SUBDUED).size(11.5));
                let v = form.values.entry(p.key.clone()).or_insert(serde_json::Value::Null);
                match p.kind {
                    ParamKind::Text => {
                        let mut s = v.as_str().unwrap_or("").to_string();
                        let te = if p.multiline { egui::TextEdit::multiline(&mut s).desired_rows(3) } else { egui::TextEdit::singleline(&mut s) };
                        if ui.add(te.desired_width(250.0)).changed() {
                            *v = serde_json::json!(s);
                        }
                    }
                    ParamKind::List => {
                        if let Some(x) = json_list_edit(ui, ("part_list", &p.key), v, 250.0) {
                            *v = x;
                        }
                    }
                    ParamKind::Bool => {
                        let mut b = v.as_bool().unwrap_or(false);
                        if ui.checkbox(&mut b, "").changed() {
                            *v = serde_json::json!(b);
                        }
                    }
                    ParamKind::Number => {
                        let mut x = v.as_f64().unwrap_or(0.0);
                        if ui.add(egui::DragValue::new(&mut x).speed(0.05).max_decimals(3)).changed() {
                            *v = serde_json::json!(x);
                        }
                    }
                    ParamKind::Color => {
                        let c = v.as_array().map(|a| a.iter().map(|x| x.as_u64().unwrap_or(255) as u8).collect::<Vec<_>>()).filter(|a| a.len() >= 3).map_or([255, 255, 255, 255], |a| [a[0], a[1], a[2], *a.get(3).unwrap_or(&255)]);
                        let mut col = Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]);
                        if ui.color_edit_button_srgba(&mut col).changed() {
                            let a = col.to_srgba_unmultiplied();
                            *v = serde_json::json!(a);
                        }
                    }
                    ParamKind::Choice => {
                        let cur = v.as_str().unwrap_or("").to_string();
                        let shown = p.choices.iter().find(|c| c.value() == cur).map_or(cur.clone(), |c| c.label().to_string());
                        egui::ComboBox::from_id_salt(("choice", &p.key)).width(250.0).selected_text(shown).show_ui(ui, |ui| {
                            for c in &p.choices {
                                if ui.selectable_label(c.value() == cur, c.label()).clicked() {
                                    *v = serde_json::json!(c.value());
                                    changed_choice = true;
                                }
                            }
                        });
                    }
                    ParamKind::Image => {
                        let cur = v.as_str().unwrap_or("").to_string();
                        let dir = p.dir.clone().unwrap_or_else(|| cur.rsplit_once('/').map_or(String::new(), |d| d.0.to_string()));
                        let files: Vec<String> = {
                            let mut f: Vec<String> = std::fs::read_dir(root.join(&dir))
                                .into_iter()
                                .flatten()
                                .flatten()
                                .map(|e| e.path())
                                .filter(|p| MediaKind::of(p) == Some(MediaKind::Image))
                                .map(|p| p.strip_prefix(&root).unwrap_or(&p).to_string_lossy().to_string())
                                .collect();
                            f.sort();
                            f
                        };
                        ui.horizontal(|ui| {
                            let name = cur.rsplit('/').next().unwrap_or(&cur).to_string();
                            egui::ComboBox::from_id_salt(("image", &p.key)).width(200.0).selected_text(name).height(360.0).show_ui(ui, |ui| {
                                for f in &files {
                                    let n = f.rsplit('/').next().unwrap_or(f);
                                    if ui.selectable_label(*f == cur, n).clicked() {
                                        *v = serde_json::json!(f);
                                    }
                                }
                            });
                            if ui.button(ph::FOLDER_OPEN).on_hover_text("Choose an image file…").clicked() {
                                if let Some(f) = rfd::FileDialog::new().add_filter("image", &["png", "jpg", "jpeg"]).set_directory(root.join(&dir)).pick_file() {
                                    *v = serde_json::json!(f.strip_prefix(&root).unwrap_or(&f).to_string_lossy());
                                }
                            }
                        });
                    }
                }
                ui.end_row();
            }
        });
        if changed_choice {
            apply_choice_sets(&form.part, &mut form.values);
        }
        // a preview of the picked image(s)
        for p in params.iter().filter(|p| p.kind == ParamKind::Image) {
            if let Some(rel) = form.values.get(&p.key).and_then(|v| v.as_str()) {
                let abs = root.join(rel);
                if let Some(t) = app.insert.thumbs.as_mut().and_then(|th| th.get(ctx, &abs, MediaKind::Image)) {
                    let [w, h] = t.size();
                    let k = 120.0 / (w.max(h) as f32);
                    ui.add_space(4.0);
                    ui.image((t.id(), vec2(w as f32 * k, h as f32 * k)));
                }
            }
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let b = egui::Button::new(RichText::new(format!("{}  Insert at {:.2} s", ph::PLUS, app.t)).color(Color32::from_rgb(20, 16, 12)).strong()).fill(ACCENT);
            if ui.add(b).on_hover_text("On new tracks above the selected clip, grouped in a folder").clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter) && i.modifiers.command) {
                go = true;
            }
            if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                keep = false;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(egui::Button::new(RichText::new(ph::FILE_CODE).color(T_SUBDUED)).frame(false)).on_hover_text(format!("{}\nShow the part file in Finder", app.rel(&form.path))).clicked() {
                    let _ = std::process::Command::new("open").arg("-R").arg(&form.path).spawn();
                }
            });
        });
    });
    if go {
        insert_part(app, &form);
        keep = false;
    }
    if keep {
        app.insert.form = Some(form);
    }
}

/// Finish a drag out of the panel: dropped anywhere but the panel itself
/// inserts at the playhead (on the stage, sprites land at the drop point).
pub fn handle_drop(app: &mut App, ctx: &egui::Context) {
    let Some(d) = egui::DragAndDrop::payload::<Drag>(ctx) else { return };
    let pos = ctx.pointer_latest_pos();
    if let Some(p) = pos {
        // what's being dragged, under the pointer
        let (glyph, name) = match &*d {
            Drag::Media(it, _) => (kind_icon(it.kind), it.name()),
            Drag::Part(p) => (ph::PUZZLE_PIECE, p.file_stem().map_or(String::new(), |s| s.to_string_lossy().to_string())),
        };
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("insert_drag")));
        let g = painter.layout_no_wrap(format!("{glyph}  {name}"), egui::FontId::proportional(12.0), Color32::WHITE);
        let r = Rect::from_min_size(p + vec2(14.0, 10.0), g.size() + vec2(14.0, 8.0));
        painter.rect_filled(r, 4.0, Color32::from_rgb(150, 84, 34));
        painter.galley(r.min + vec2(7.0, 4.0), g, Color32::WHITE);
    }
    if !ctx.input(|i| i.pointer.any_released()) {
        return;
    }
    egui::DragAndDrop::clear_payload(ctx);
    let Some(p) = pos else { return };
    if app.insert.panel.is_some_and(|r| r.contains(p)) {
        return;
    }
    // the stage leaves its canvas mapping for us: (canvas rect on screen, points per px)
    let stage = ctx.data(|dt| dt.get_temp::<(Rect, f32)>(egui::Id::new("stage_canvas")));
    let drop = stage.filter(|(r, _)| r.contains(p)).map(|(r, k)| {
        let c = [(p.x - r.min.x) / k, (p.y - r.min.y) / k];
        // through the preview camera's push-in, back to scene px
        let c = if app.camera_on { cutout_core::plan::camera(&app.scene, app.t).invert().map_or(c, |inv| inv.apply(c)) } else { c };
        [c[0].round(), c[1].round()]
    });
    match &*d {
        Drag::Media(it, mode) => insert_media(app, it, *mode, drop),
        Drag::Part(path) => open_form(app, path),
    }
}

/// A list param as one line of JSON: the new array once what's typed parses as one.
pub(crate) fn json_list_edit(ui: &mut egui::Ui, id: impl std::hash::Hash, v: &serde_json::Value, width: f32) -> Option<serde_json::Value> {
    let id = egui::Id::new(id);
    let shown = if v.is_null() { "[]".to_string() } else { v.to_string() };
    let mut buf: String = ui.data(|d| d.get_temp::<String>(id)).unwrap_or_else(|| shown.clone());
    let ok = serde_json::from_str::<serde_json::Value>(&buf).map_or(false, |x| x.is_array());
    let r = ui.add(egui::TextEdit::singleline(&mut buf).font(egui::TextStyle::Monospace).desired_width(width).text_color_opt((!ok).then_some(Color32::from_rgb(240, 120, 90))))
        .on_hover_text("A JSON array, e.g. [[x, y, w, h], ...]");
    let mut out = None;
    if r.changed() {
        if let Ok(x) = serde_json::from_str::<serde_json::Value>(&buf) {
            if x.is_array() && x != *v {
                out = Some(x);
            }
        }
    }
    if r.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, buf));
    } else {
        ui.data_mut(|d| d.remove::<String>(id));
    }
    out
}
