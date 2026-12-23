//! cutout-editor: drag, keyframe and time cutout scenes on the GPU.
//!
//!   cutout-editor [scene.json | project-folder]
//!
//! Without a scene it opens the project browser.

mod ai;
mod audio;
mod captions_ui;
mod cover;
mod diag;
mod fx_ui;
mod import;
mod insert;
mod keys;
mod overlay;
mod words_edit;
mod panels;
mod projects;
mod proxy;
mod shape_ui;
mod stage;
mod timeline;
mod update;

use cutout_core::gpu::Gpu;
use cutout_core::{plan, scene, Assets, Scene};
use eframe::egui;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

fn main() -> eframe::Result<()> {
    // opened from Applications, PATH is bare: Homebrew's ffmpeg has to be found
    let path = std::env::var("PATH").unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
    for d in ["/opt/homebrew/bin", "/usr/local/bin"] {
        if !dirs.iter().any(|x| x == Path::new(d)) {
            dirs.push(d.into());
        }
    }
    if let Ok(p) = std::env::join_paths(dirs) {
        std::env::set_var("PATH", p);
    }
    diag::init();
    let arg = std::env::args().nth(1).map(PathBuf::from);
    let opts = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        viewport: egui::ViewportBuilder::default().with_inner_size([1500.0, 980.0]).with_min_inner_size([900.0, 600.0]).with_title("Cutout").with_icon(eframe::icon_data::from_png_bytes(include_bytes!("icon.png")).expect("icon")),
        ..Default::default()
    };
    let r = eframe::run_native("cutout", opts, Box::new(move |cc| Ok(Box::new(App::new(cc, arg)))));
    if let Err(e) = &r {
        log::error!("eframe stopped: {e}");
    }
    r
}

pub struct History {
    undo: Vec<Scene>,
    redo: Vec<Scene>,
}

pub struct App {
    pub path: Option<PathBuf>,
    pub scene: Scene,
    pub assets: Assets,
    gpu: Gpu,
    render_state: eframe::egui_wgpu::RenderState,
    pub tex_id: Option<egui::TextureId>,
    /// Playhead, seconds.
    pub t: f32,
    pub playing: Option<(Instant, f32)>,
    pub selected: Option<usize>,
    history: History,
    /// Scene before the current gesture's first edit (pushed to undo on that edit).
    pre: Option<Scene>,
    in_gesture: bool,
    last_edit: Instant,
    /// Bumped on every edit: the stage redraws when (t, rev, res, camera) changes.
    pub rev: u64,
    pub dirty: bool,
    drawn: Option<(f32, u64, f32, bool)>,
    pub last_plan: Option<plan::FramePlan>,
    pub draw_ms: f32,
    pub stage: stage::StageState,
    pub camera_on: bool,
    pub show_safe: bool,
    pub overlay: overlay::Overlay,
    pub snap: bool,
    /// Trims and deletes on the main track close the gap (clips after it move).
    pub ripple: bool,
    /// A time to show instead of the playhead's: the frame a trim is cutting at.
    pub peek: Option<f32>,
    pub import: import::Import,
    pub export_opts: ExportOpts,
    pub show_export: bool,
    pub updater: update::Updater,
    shot: diag::Shot,
    mouse: diag::Mouse,
    pub interacting: bool,
    pub errors: Vec<String>,
    pub status: String,
    mtime: Option<SystemTime>,
    last_poll: Instant,
    last_autosave: Instant,
    changed_on_disk: bool,
    autosave_offer: Option<PathBuf>,
    pub tl: timeline::TlState,
    pub words: Vec<cutout_core::words::Word>,
    words_key: Option<(String, u32)>,
    pub beats: Vec<f32>,
    pub audio: Option<audio::Audio>,
    /// Waveforms of the files audio clips play.
    pub waves: audio::Waves,
    pub export: Option<Export>,
    pub ai: ai::Ai,
    pub show_ai: bool,
    pub words_dirty: bool,
    pub transcript: Option<String>,
    /// Scenes we came from by opening a comp (the toolbar's back button).
    pub comp_trail: Vec<PathBuf>,
    /// The Insert panel (⌘I): media shelves, parts, effects.
    pub insert: insert::InsertState,
    /// The project browser (⌘O) and the Cover tab.
    pub browser: projects::Browser,
    /// CUTOUT_AUTOPLAY: start playing once the scene has loaded.
    autoplay: bool,
    /// CUTOUT_QUIT_AFTER: close the window at this time.
    quit_at: Option<Instant>,
    pub stats: diag::PlayStats,
    /// How long the last stage draw took (any resolution), ms.
    last_draw_ms: f32,
    /// Stage resolution while playing (the toolbar's playback resolution).
    pub play_res: PlayRes,
    /// Playback reads the low-res proxies (renders/proxies) when they're made.
    pub use_proxies: bool,
    pub proxies: proxy::Proxies,
    /// A scene opened at this time still needs its proxies looked for.
    proxy_scan: Option<Instant>,
}

/// The stage's resolution during playback (paused is always full).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PlayRes {
    /// Half, or a quarter when half can't keep up.
    Auto,
    Full,
    Half,
    Quarter,
}
impl PlayRes {
    pub const ALL: [PlayRes; 4] = [PlayRes::Auto, PlayRes::Full, PlayRes::Half, PlayRes::Quarter];
    pub fn label(&self) -> &'static str {
        match self {
            PlayRes::Auto => "Auto",
            PlayRes::Full => "Full",
            PlayRes::Half => "1/2",
            PlayRes::Quarter => "1/4",
        }
    }
}

pub struct Export {
    child: std::process::Child,
    out: PathBuf,
    tmp: PathBuf,
    log: std::sync::Arc<std::sync::Mutex<String>>,
    pub progress: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ExportKind {
    #[default]
    Mp4,
    Gif,
    Mov,
}
impl ExportKind {
    pub fn ext(self) -> &'static str {
        match self {
            ExportKind::Mp4 => "mp4",
            ExportKind::Gif => "gif",
            ExportKind::Mov => "mov",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ExportOpts {
    pub kind: ExportKind,
    /// The longer side in px (None: the canvas size); one for video, one for GIFs.
    pub side: Option<u32>,
    pub gif_side: Option<u32>,
    pub gif_fps: u32,
}
impl Default for ExportOpts {
    fn default() -> Self {
        ExportOpts { kind: ExportKind::Mp4, side: None, gif_side: Some(640), gif_fps: 15 }
    }
}
impl ExportOpts {
    /// Output size for a scene.
    pub fn size(&self, s: &Scene) -> (u32, u32) {
        let side = if self.kind == ExportKind::Gif { self.gif_side } else { self.side };
        let k = side.map_or(1.0, |v| (v as f32 / s.width.max(s.height) as f32).min(1.0));
        ((s.width as f32 * k).round() as u32 & !1, (s.height as f32 * k).round() as u32 & !1)
    }
    fn args(&self, s: &Scene) -> Vec<String> {
        let mut v = vec![];
        let side = if self.kind == ExportKind::Gif { self.gif_side } else { self.side };
        let k = side.map_or(1.0, |v| (v as f32 / s.width.max(s.height) as f32).min(1.0));
        v.extend(["--scale".into(), format!("{k}")]);
        if self.kind == ExportKind::Gif {
            v.extend(["--fps".into(), format!("{}", (self.gif_fps as f32).min(s.fps))]);
        }
        v
    }
}

pub fn empty_scene() -> Scene {
    serde_json::from_str(
        r#"{"version":1,"duration":5,"layers":[{"id":"paper","type":"solid","color":[226,218,200,255],"size":[1080,1920],"transform":{"position":[540,960]}}]}"#,
    )
    .unwrap()
}

impl App {
    fn new(cc: &eframe::CreationContext, arg: Option<PathBuf>) -> App {
        let rs = cc.wgpu_render_state.clone().expect("cutout-editor needs the wgpu renderer");
        // wgpu panics on an uncaptured error by default (inside winit's callback,
        // where it can't be seen); log instead, and say when the device goes away
        rs.device.on_uncaptured_error(Box::new(|e| log::error!("wgpu: {e}")));
        rs.device.set_device_lost_callback(|why, msg| log::error!("wgpu device lost ({why:?}): {msg}"));
        log::info!(target: "cutout", "gpu: {:?}", rs.adapter.get_info());
        let gpu = Gpu::new(rs.device.clone(), rs.queue.clone());
        style(&cc.egui_ctx);
        let root = scene::find_root(&arg.clone().unwrap_or_else(|| std::env::current_dir().unwrap()));
        let mut app = App {
            path: None,
            scene: empty_scene(),
            assets: { let mut a = Assets::new(root); a.background = true; a },
            gpu,
            render_state: rs,
            tex_id: None,
            t: 0.0,
            playing: None,
            selected: None,
            history: History { undo: vec![], redo: vec![] },
            pre: None,
            in_gesture: false,
            last_edit: Instant::now(),
            rev: 0,
            dirty: false,
            drawn: None,
            last_plan: None,
            draw_ms: 0.0,
            stage: Default::default(),
            camera_on: true,
            show_safe: true,
            overlay: Default::default(),
            snap: true,
            ripple: false,
            peek: None,
            import: Default::default(),
            export_opts: Default::default(),
            show_export: false,
            updater: update::Updater::check(cc.egui_ctx.clone()),
            shot: Default::default(),
            mouse: Default::default(),
            interacting: false,
            errors: vec![],
            status: String::new(),
            mtime: None,
            last_poll: Instant::now(),
            last_autosave: Instant::now(),
            changed_on_disk: false,
            autosave_offer: None,
            tl: Default::default(),
            words: vec![],
            words_key: None,
            beats: vec![],
            audio: None,
            waves: Default::default(),
            export: None,
            ai: ai::Ai::new(),
            show_ai: false,
            words_dirty: false,
            transcript: None,
            comp_trail: vec![],
            insert: Default::default(),
            browser: Default::default(),
            autoplay: diag::autoplay(),
            quit_at: diag::quit_after().map(|s| Instant::now() + Duration::from_secs_f32(s)),
            stats: Default::default(),
            last_draw_ms: 0.0,
            play_res: PlayRes::Auto,
            use_proxies: true,
            proxies: Default::default(),
            proxy_scan: None,
        };
        match arg {
            Some(p) => {
                // a project folder opens its timeline
                let p = match cutout_core::project::Project::of(&p).filter(|_| p.is_dir()) {
                    Some(pr) => pr.timeline,
                    None => p,
                };
                app.open(&p);
                if let Some(pr) = cutout_core::project::Project::of(&p) {
                    let canon = |x: &Path| std::fs::canonicalize(x).unwrap_or(x.to_path_buf());
                    if canon(&pr.timeline) == canon(&p) {
                        app.browser.remember(&pr.timeline);
                    } else if canon(&pr.cover) == canon(&p) {
                        // a project's cover.json opens in the Cover tab
                        app.browser.cover = Some(projects::CoverMode { timeline: pr.timeline.clone(), cover: p.clone(), t: 0.0 });
                    }
                }
            }
            None => app.browser.show(),
        }
        app
    }

    // ---------------------------------------------------------------- files

    pub fn open(&mut self, p: &Path) {
        match Scene::load(p) {
            Ok(s) => {
                let root = scene::find_root(p);
                if root != self.assets.root {
                    self.assets = Assets::new(root);
                    self.assets.background = true;
                }
                self.scene = s;
                self.ripple = self.scene.fit_length;
                self.tl.pps = 0.0;
                self.path = Some(p.to_path_buf());
                self.mtime = mtime(p);
                self.history = History { undo: vec![], redo: vec![] };
                self.selected = None;
                self.t = self.t.min(self.scene.duration);
                self.dirty = false;
                self.changed_on_disk = false;
                self.rev += 1;
                self.status = format!("opened {}", self.rel(p));
                self.warm_up();
                // proxies start once the first audio mix is in (both want every core)
                self.proxy_scan = Some(Instant::now());
                let auto = self.autosave_path();
                self.autosave_offer = auto.filter(|a| mtime(a).zip(self.mtime).map_or(false, |(a, f)| a > f));
            }
            Err(e) => self.status = format!("{e:#}"),
        }
    }

    /// Decode sources and build textures on worker threads before the first draw.
    fn warm_up(&mut self) {
        let t0 = Instant::now();
        let n = (self.scene.duration * 4.0).ceil() as usize;
        let times: Vec<f32> = (0..=n).map(|i| (i as f32 * 0.25).min(self.scene.duration)).collect();
        self.assets.prebuild(&self.scene, &times);
        self.status += &format!(" ({:.0} ms to load)", t0.elapsed().as_secs_f32() * 1000.0);
    }

    /// Edit the scene behind comp layer i (saving this one first, so the
    /// way back shows it as it was).
    pub fn open_comp(&mut self, i: usize) {
        let Some(cutout_core::LayerKind::Comp(c)) = self.scene.layers.get(i).map(|l| &l.kind) else { return };
        let target = self.assets.resolve(&c.path);
        if !target.is_file() {
            self.status = format!("no scene at {}", target.display());
            return;
        }
        let Some(here) = self.path.clone() else {
            self.status = "save this scene first, to come back to it".into();
            return;
        };
        if self.dirty {
            self.save();
            if self.dirty {
                return;
            }
        }
        self.comp_trail.push(here);
        self.t = 0.0;
        self.open(&target);
        self.status = format!("editing comp {} (back: ◀ in the toolbar)", self.rel(&target));
    }

    /// Back to the scene a comp was opened from.
    pub fn comp_back(&mut self) {
        let Some(p) = self.comp_trail.pop() else { return };
        if self.dirty {
            self.save();
            if self.dirty {
                self.comp_trail.push(p);
                return;
            }
        }
        self.open(&p);
    }

    pub fn rel(&self, p: &Path) -> String {
        p.strip_prefix(&self.assets.root).unwrap_or(p).display().to_string()
    }

    pub fn save(&mut self) {
        let Some(p) = self.path.clone() else {
            return self.save_as();
        };
        if self.words_dirty {
            if let Err(e) = words_edit::save(self) {
                self.status = format!("words not saved: {e:#}");
                return;
            }
        }
        match self.scene.save(&p) {
            Ok(()) => {
                self.dirty = false;
                self.mtime = mtime(&p);
                self.changed_on_disk = false;
                if let Some(a) = self.autosave_path() {
                    let _ = std::fs::remove_file(a);
                }
                self.status = format!("saved {}", self.rel(&p));
            }
            Err(e) => self.status = format!("save failed: {e:#}"),
        }
    }

    /// Where file dialogs start: the reels repo keeps scenes in projects/.
    fn scenes_dir(&self) -> PathBuf {
        if let Some(d) = self.path.as_ref().and_then(|p| p.parent()) {
            return d.to_path_buf();
        }
        cutout_core::project::scenes_dir(&self.assets.root).unwrap_or_else(|| self.assets.root.clone())
    }

    pub fn save_as(&mut self) {
        let dir = self.scenes_dir();
        if let Some(p) = rfd::FileDialog::new().add_filter("scene", &["json"]).set_directory(dir).set_file_name("scene.json").save_file() {
            self.path = Some(p);
            self.save();
        }
    }

    pub fn open_dialog(&mut self) {
        let dir = self.scenes_dir();
        if let Some(p) = rfd::FileDialog::new().add_filter("scene", &["json"]).set_directory(dir).pick_file() {
            self.open(&p);
        }
    }

    fn autosave_path(&self) -> Option<PathBuf> {
        let p = self.path.as_ref()?;
        Some(self.assets.root.join("renders/autosave").join(p.file_name()?))
    }

    fn autosave(&mut self) {
        if !self.dirty || self.last_autosave.elapsed() < Duration::from_secs(20) {
            return;
        }
        self.last_autosave = Instant::now();
        if let Some(a) = self.autosave_path() {
            let _ = std::fs::create_dir_all(a.parent().unwrap());
            if self.scene.save(&a).is_ok() {
                self.status = format!("autosaved to {}", self.rel(&a));
            }
        }
    }

    /// Pick up edits made outside (the cloud Claude, a text editor, git pull).
    fn poll_disk(&mut self) {
        if self.last_poll.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.last_poll = Instant::now();
        let Some(p) = self.path.clone() else { return };
        let m = mtime(&p);
        if m.is_some() && m != self.mtime {
            if self.dirty {
                self.changed_on_disk = true;
            } else {
                self.reload_keep_selection(&p);
            }
        }
    }

    fn reload_keep_selection(&mut self, p: &Path) {
        let sel = self.selected.and_then(|i| self.scene.layers.get(i)).map(|l| l.id.clone());
        let t = self.t;
        let hist = std::mem::replace(&mut self.history, History { undo: vec![], redo: vec![] });
        let old = self.scene.clone();
        self.open(p);
        self.history = hist;
        self.history.undo.push(old);
        self.t = t.min(self.scene.duration);
        self.selected = sel.and_then(|id| self.scene.layers.iter().position(|l| l.id == id));
        self.status = format!("reloaded {} (changed on disk)", self.rel(p));
    }

    fn ai_context(&self) -> ai::AiContext {
        let sel = self.selected.and_then(|i| self.scene.layers.get(i));
        let keys = self.tl.sel.iter().filter_map(|k| {
            let l = self.scene.layers.get(k.layer)?;
            Some(format!("{} {} key #{}", l.id, keys::prop_label(&self.scene, k.layer, k.prop).to_lowercase(), k.idx + 1))
        });
        ai::AiContext {
            root: self.assets.root.clone(),
            scene_path: self.path.as_ref().map(|p| std::fs::canonicalize(p).unwrap_or(p.clone())),
            t: self.t,
            selected: sel.map(|l| (l.id.clone(), serde_json::to_string_pretty(l).unwrap_or_default())),
            selected_keys: keys.collect(),
            canvas: (self.scene.width, self.scene.height),
            fps: self.scene.fps,
        }
    }

    fn ai_panel(&mut self, ctx: &egui::Context) {
        let cx = self.ai_context();
        let mut sent = None;
        egui::SidePanel::right("claude").resizable(true).default_width(340.0).min_width(280.0).frame(egui::Frame::new()).show(ctx, |ui| {
            sent = self.ai.ui(ui, &cx);
        });
        if let Some(msg) = sent {
            // Claude edits the file on disk, so it must hold what's on screen
            if self.dirty {
                self.save();
            }
            let cx = self.ai_context();
            self.ai.send(msg, &cx);
        }
    }

    // ---------------------------------------------------------------- edits

    /// Call after changing `scene`. The first edit of a gesture records undo.
    pub fn edited(&mut self) {
        if !self.in_gesture {
            if let Some(pre) = self.pre.take() {
                self.history.undo.push(pre);
                if self.history.undo.len() > 300 {
                    self.history.undo.remove(0);
                }
                self.history.redo.clear();
            }
            self.in_gesture = true;
        }
        self.last_edit = Instant::now();
        cutout_core::cut::settle(&mut self.scene);
        self.rev += 1;
        self.dirty = true;
    }

    fn mouse_script(&self) -> bool {
        self.mouse.running()
    }

    /// New videos came in: make their playback copies.
    pub fn look_for_proxies(&mut self) {
        self.proxy_scan = Some(Instant::now());
    }

    pub fn undo(&mut self) {
        if let Some(s) = self.history.undo.pop() {
            self.history.redo.push(std::mem::replace(&mut self.scene, s));
            self.after_history();
        }
    }
    pub fn redo(&mut self) {
        if let Some(s) = self.history.redo.pop() {
            self.history.undo.push(std::mem::replace(&mut self.scene, s));
            self.after_history();
        }
    }
    fn after_history(&mut self) {
        self.rev += 1;
        self.dirty = true;
        self.in_gesture = false;
        if self.selected.map_or(false, |i| i >= self.scene.layers.len()) {
            self.selected = None;
        }
    }

    pub fn frame_dt(&self) -> f32 {
        1.0 / self.scene.fps.max(1.0)
    }
    /// Snap a time to the frame grid.
    pub fn quantize(&self, t: f32) -> f32 {
        ((t * self.scene.fps).round() / self.scene.fps).clamp(0.0, self.scene.duration)
    }

    // ---------------------------------------------------------------- drawing

    /// Draw the stage texture if anything it depends on changed.
    pub fn redraw(&mut self) {
        // captions on the scene's words follow word edits before they're saved
        if self.assets.captions.set_scene_words(&self.words) {
            self.rev += 1;
        }
        let res = if self.playing.is_some() {
            match self.play_res {
                PlayRes::Full => 1.0,
                PlayRes::Half => 0.5,
                PlayRes::Quarter => 0.25,
                // a quarter once half-res frames take longer than a 30 fps frame has
                PlayRes::Auto if self.stats.slow => 0.25,
                PlayRes::Auto => 0.5,
            }
        } else if self.interacting && self.draw_ms > 12.0 {
            0.5
        } else {
            1.0
        };
        let t = self.peek.unwrap_or(self.t);
        let key = (t, self.rev, res, self.camera_on);
        if self.drawn == Some(key) {
            return;
        }
        let t0 = Instant::now();
        let mut errs = vec![];
        let p = cutout_core::prof::time(cutout_core::prof::Stage::Plan, || plan::build_opts(&self.scene, &mut self.assets, t, res, self.camera_on, &mut errs));
        if self.playing.is_some() {
            self.assets.look_ahead(&self.scene, t, res);
        }
        let resized = cutout_core::prof::time(cutout_core::prof::Stage::Draw, || {
            let mut enc = self.gpu.device.create_command_encoder(&Default::default());
            let resized = self.gpu.draw(&p, &mut enc);
            self.gpu.queue.submit([enc.finish()]);
            resized
        });
        if resized || self.tex_id.is_none() {
            let view = &self.gpu.targets().unwrap().display_view;
            let mut r = self.render_state.renderer.write();
            match self.tex_id {
                Some(id) => r.update_egui_texture_from_wgpu_texture(&self.render_state.device, view, eframe::wgpu::FilterMode::Linear, id),
                None => self.tex_id = Some(r.register_native_texture(&self.render_state.device, view, eframe::wgpu::FilterMode::Linear)),
            }
        }
        if res == 1.0 {
            self.draw_ms = t0.elapsed().as_secs_f32() * 1000.0;
        }
        self.last_draw_ms = t0.elapsed().as_secs_f32() * 1000.0;
        if self.playing.is_some() {
            self.stats.draws += 1;
            self.stats.draw_ms += t0.elapsed().as_secs_f32() * 1000.0;
            // the first video layer: which source frame it shows, and whether that's the one wanted
            if let Some(it) = p.items.iter().find(|it| it.key.starts_with("baked|")) {
                let shown = it.key.split('|').nth(2).and_then(|v| v.parse::<usize>().ok());
                let layer = &self.scene.layers[it.layer];
                if let (Some(shown), cutout_core::LayerKind::Baked(b)) = (shown, &layer.kind) {
                    let want = Assets::baked_frame(b, layer, self.t, usize::MAX);
                    self.stats.shown.push(shown);
                    if shown != want {
                        self.stats.dropped += 1;
                        self.stats.dropped_total += 1;
                    }
                }
            }
        }
        self.errors = errs;
        self.last_plan = Some(p);
        self.drawn = Some(key);
    }
}

fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

fn style(ctx: &egui::Context) {
    // macOS fonts: Helvetica Neue for the UI, Menlo for numbers, Arial Unicode /
    // Apple Symbols for arrows and shapes (egui's built-in font lacks them).
    let mut fonts = egui::FontDefinitions::default();
    let load = |path: &str, index: u32| std::fs::read(path).ok().map(|b| egui::FontData { index, ..egui::FontData::from_owned(b) });
    let mut add = |name: &str, data: Option<egui::FontData>, fam: egui::FontFamily, front: bool| {
        if let Some(d) = data {
            fonts.font_data.insert(name.into(), std::sync::Arc::new(d));
            let v = fonts.families.entry(fam).or_default();
            if front {
                v.insert(0, name.into())
            } else {
                v.push(name.into())
            }
        }
    };
    add("helvetica", load("/System/Library/Fonts/HelveticaNeue.ttc", 0), egui::FontFamily::Proportional, true);
    add("menlo", load("/System/Library/Fonts/Menlo.ttc", 0), egui::FontFamily::Monospace, true);
    for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        add("symbols", load("/System/Library/Fonts/Apple Symbols.ttf", 0), fam.clone(), false);
        add("unicode", load("/System/Library/Fonts/Supplemental/Arial Unicode.ttf", 0), fam, false);
    }
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    // bold Helvetica for the platform mock overlays
    if let Some(d) = load("/System/Library/Fonts/HelveticaNeue.ttc", 1) {
        fonts.font_data.insert("helvetica_bold".into(), std::sync::Arc::new(d));
        fonts.families.insert(egui::FontFamily::Name("bold".into()), vec!["helvetica_bold".into(), "phosphor".into(), "helvetica".into(), "unicode".into()]);
    } else {
        let v = fonts.families[&egui::FontFamily::Proportional].clone();
        fonts.families.insert(egui::FontFamily::Name("bold".into()), v);
    }
    ctx.set_fonts(fonts);

    // values after rerun's re_ui: few grey levels, flat buttons, accent only on selection
    use egui::Color32 as C;
    let mut v = egui::Visuals::dark();
    v.panel_fill = C::from_rgb(20, 24, 25);
    v.window_fill = C::from_rgb(28, 33, 35);
    v.window_stroke = egui::Stroke::new(1.0f32, C::from_rgb(45, 51, 54));
    v.window_corner_radius = egui::CornerRadius::same(8);
    v.menu_corner_radius = egui::CornerRadius::same(6);
    v.popup_shadow = egui::epaint::Shadow { offset: [0, 10], blur: 30, spread: 0, color: C::from_black_alpha(140) };
    v.window_shadow = v.popup_shadow;
    v.extreme_bg_color = C::from_rgb(10, 12, 13);
    v.faint_bg_color = C::from_rgb(26, 30, 32);
    v.selection.bg_fill = C::from_rgb(150, 84, 34);
    v.selection.stroke = egui::Stroke::new(1.0f32, C::from_rgb(255, 205, 160));
    v.hyperlink_color = C::from_rgb(232, 140, 64);
    let subdued = C::from_rgb(125, 140, 146);
    let default = C::from_rgb(202, 216, 222);
    let w = &mut v.widgets;
    w.noninteractive.bg_stroke = egui::Stroke::new(1.0f32, C::from_rgb(38, 43, 46));
    w.noninteractive.fg_stroke = egui::Stroke::new(1.0f32, subdued);
    w.noninteractive.bg_fill = C::from_rgb(20, 24, 25);
    for (st, bg, fg) in [(&mut w.inactive, C::from_rgb(38, 43, 46), default), (&mut w.hovered, C::from_rgb(55, 63, 66), C::WHITE), (&mut w.active, C::from_rgb(70, 80, 84), C::WHITE), (&mut w.open, C::from_rgb(45, 51, 54), C::WHITE)] {
        st.bg_fill = bg;
        st.weak_bg_fill = bg;
        st.bg_stroke = egui::Stroke::NONE;
        st.fg_stroke = egui::Stroke::new(1.0f32, fg);
        st.corner_radius = egui::CornerRadius::same(4);
        st.expansion = 0.0;
    }
    // idle buttons sit flat on the panel until hovered
    w.inactive.weak_bg_fill = C::TRANSPARENT;
    ctx.options_mut(|o| o.theme_preference = egui::ThemePreference::Dark);
    ctx.set_visuals_of(egui::Theme::Dark, v);
    ctx.style_mut_of(egui::Theme::Dark, |s| {
        s.spacing.item_spacing = egui::vec2(6.0, 5.0);
        s.spacing.button_padding = egui::vec2(7.0, 3.0);
        s.spacing.interact_size.y = 20.0;
        s.spacing.menu_margin = egui::Margin::same(6);
        s.spacing.indent = 14.0;
        s.spacing.scroll.bar_width = 6.0;
        s.interaction.tooltip_delay = 0.25;
        s.interaction.show_tooltips_only_when_still = false;
        use egui::{FontFamily::*, FontId, TextStyle};
        s.text_styles = [
            (TextStyle::Heading, FontId::new(15.0, Proportional)),
            (TextStyle::Body, FontId::new(12.5, Proportional)),
            (TextStyle::Button, FontId::new(12.5, Proportional)),
            (TextStyle::Small, FontId::new(10.5, Proportional)),
            (TextStyle::Monospace, FontId::new(11.5, Monospace)),
        ]
        .into();
    });
}

pub const ACCENT: egui::Color32 = egui::Color32::from_rgb(232, 140, 64);

impl eframe::App for App {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.mouse.play(raw);
    }

    fn on_exit(&mut self) {
        log::info!(target: "cutout", "window closed: exiting (t = {:.2}s, playing: {})", self.t, self.playing.is_some());
        log::logger().flush();
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let frame_start = Instant::now();
        // where a slow frame went (logged with the slow-frame warning)
        let mut marks: Vec<(&str, Instant)> = vec![];
        if !self.in_gesture {
            self.pre = Some(self.scene.clone());
        }
        self.poll_disk();
        self.autosave();
        self.keyboard(ctx);
        marks.push(("disk/keys", Instant::now()));
        if self.autoplay && self.path.is_some() && self.playing.is_none() {
            self.autoplay = false;
            log::info!(target: "cutout", "autoplay: playing from {:.2}s", self.t);
            self.toggle_play();
        }
        if let Some(q) = self.quit_at {
            if Instant::now() >= q {
                log::info!(target: "cutout", "CUTOUT_QUIT_AFTER reached: closing");
                self.quit_at = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                ctx.request_repaint_after(q - Instant::now());
            }
        }
        self.peek = None;
        self.shot.tick(ctx);
        projects::poll(self, ctx);
        import::poll(self, ctx);
        marks.push(("projects", Instant::now()));
        if self.browser.open {
            projects::browser(self, ctx);
            return;
        }

        if self.assets.collect() {
            self.drawn = None;
        }
        marks.push(("collect", Instant::now()));
        if self.assets.busy() {
            ctx.request_repaint_after(Duration::from_millis(30));
        }
        let sync_t = Instant::now();
        audio::sync(self);
        let sync_ms = sync_t.elapsed().as_secs_f32() * 1000.0;
        if let Some(at) = self.proxy_scan {
            let audio_settled = self.audio.as_ref().map_or(true, |a| a.has_samples() || a.error.is_some());
            if audio_settled || at.elapsed() > Duration::from_secs(10) {
                self.proxy_scan = None;
                self.proxies.scan(&self.scene, &self.assets.root);
            } else {
                ctx.request_repaint_after(Duration::from_millis(250));
            }
        }
        marks.push(("proxies", Instant::now()));
        if self.proxies.status().is_some() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        // playing or not (playback can stop from the timeline too): video decoding and the audio follow
        cutout_core::assets::set_playback(self.playing.is_some());
        cutout_core::assets::set_use_proxies(self.use_proxies);
        if self.playing.is_none() {
            if let Some(a) = self.audio.as_ref().filter(|a| a.is_playing()) {
                a.stop();
            }
        }
        if self.audio.as_ref().is_some_and(|a| a.busy()) {
            ctx.request_repaint_after(Duration::from_millis(60));
        }
        let off = audio::offset(self);
        self.beats = self.audio.as_ref().map_or(vec![], |a| a.beats().iter().map(|b| b - off).collect());
        marks.push(("audio", Instant::now()));

        // playback clock: the audio device's position when there is audio
        if let Some((start, t0)) = self.playing {
            let wall = t0 + start.elapsed().as_secs_f32();
            let mut t = match self.audio.as_ref().filter(|a| a.ready()) {
                Some(a) if a.is_playing() => a.time(off),
                Some(a) => {
                    // the stream came up after play was pressed: it takes over the clock here
                    a.play(wall, off);
                    wall
                }
                None => wall,
            };
            if t >= self.scene.duration {
                t = 0.0;
                self.playing = Some((Instant::now(), 0.0));
                if let Some(a) = self.audio.as_ref().filter(|a| a.ready()) {
                    a.play(0.0, off);
                }
            }
            self.t = t.max(0.0);
            ctx.request_repaint();
        }

        panels::top_bar(self, ctx);
        marks.push(("top bar", Instant::now()));
        panels::bottom_bar(self, ctx);
        marks.push(("bottom bar", Instant::now()));
        timeline::timeline(self, ctx);
        marks.push(("timeline", Instant::now()));
        panels::inspector(self, ctx);
        marks.push(("inspector", Instant::now()));
        insert::panel(self, ctx);
        marks.push(("insert", Instant::now()));
        if self.ai.poll() {
            ctx.request_repaint();
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::J)) {
            self.show_ai = !self.show_ai;
        }
        if self.show_ai {
            self.ai_panel(ctx);
        }
        if ctx.data_mut(|d| d.remove_temp::<bool>(egui::Id::new("open_comp"))).unwrap_or(false) {
            if let Some(i) = self.selected {
                self.open_comp(i);
            }
        }
        if ctx.data_mut(|d| d.remove_temp::<bool>(egui::Id::new("open_transcript"))).unwrap_or(false) {
            words_edit::open_transcript(self);
        }
        words_edit::transcript_window(self, ctx);
        panels::transport(self, ctx);
        marks.push(("transport", Instant::now()));
        if let Some(t) = panels::take_jump(ctx) {
            if self.playing.is_some() {
                self.toggle_play();
            }
            self.t = t;
        }
        self.poll_export(ctx);
        egui::CentralPanel::default().frame(egui::Frame::default().fill(egui::Color32::from_rgb(20, 20, 22))).show(ctx, |ui| {
            stage::stage(self, ui);
        });
        marks.push(("stage", Instant::now()));
        insert::handle_drop(self, ctx);
        import::empty_hint(self, ctx);
        panels::export_window(self, ctx);
        self.banners(ctx);

        // close the undo group once the gesture is over
        let down = ctx.input(|i| i.pointer.any_down());
        if self.in_gesture && !down && self.last_edit.elapsed() > Duration::from_millis(250) {
            self.in_gesture = false;
        } else if self.in_gesture {
            ctx.request_repaint_after(Duration::from_millis(300));
        }
        if ctx.input(|i| i.viewport().close_requested()) && self.dirty {
            // keep a copy so nothing is lost, but let the window close
            self.last_autosave = Instant::now() - Duration::from_secs(60);
            self.autosave();
        }
        let title = format!(
            "Cutout — {}{}",
            self.path.as_ref().map_or("untitled".into(), |p| self.rel(p)),
            if self.dirty { " •" } else { "" }
        );
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        ctx.request_repaint_after(Duration::from_secs(1)); // disk polling
        let took = frame_start.elapsed().as_secs_f32() * 1000.0;
        if took > 250.0 {
            let mut prev = frame_start;
            let parts: Vec<String> = marks
                .iter()
                .filter_map(|(n, at)| {
                    let ms = at.duration_since(prev).as_secs_f32() * 1000.0;
                    prev = *at;
                    (ms >= 1.0).then(|| format!("{n} {ms:.0}"))
                })
                .collect();
            log::warn!(target: "cutout::play", "slow UI frame: {took:.0} ms (audio sync {:.0} ms, stage draw {:.0} ms; {})", sync_ms, self.last_draw_ms, parts.join(", "));
        }
        if self.playing.is_some() {
            self.stats.frames += 1;
            self.stats.update_max_ms = self.stats.update_max_ms.max(frame_start.elapsed().as_secs_f32() * 1000.0);
            let audio = match &self.audio {
                Some(a) => a.describe(),
                None => "no audio".into(),
            };
            self.stats.tick(self.t, || audio);
        }
    }
}

impl App {
    fn banners(&mut self, ctx: &egui::Context) {
        if self.changed_on_disk {
            egui::Window::new("Changed on disk").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_TOP, [0.0, 40.0]).show(ctx, |ui| {
                ui.label("The scene file changed on disk while you have unsaved edits.");
                ui.horizontal(|ui| {
                    if ui.button("Load theirs").clicked() {
                        if let Some(p) = self.path.clone() {
                            self.dirty = false;
                            self.reload_keep_selection(&p);
                        }
                    }
                    if ui.button("Keep mine").clicked() {
                        self.changed_on_disk = false;
                        self.mtime = self.path.as_ref().and_then(|p| mtime(p));
                    }
                });
            });
        }
        if let Some(a) = self.autosave_offer.clone() {
            egui::Window::new("Autosave").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_TOP, [0.0, 40.0]).show(ctx, |ui| {
                ui.label(format!("There is a newer autosave ({}).", self.rel(&a)));
                ui.horizontal(|ui| {
                    if ui.button("Restore it").clicked() {
                        if let Ok(s) = Scene::load(&a) {
                            if let Some(pre) = self.pre.take() {
                                self.history.undo.push(pre);
                            }
                            self.scene = s;
                            self.rev += 1;
                            self.dirty = true;
                        }
                        self.autosave_offer = None;
                    }
                    if ui.button("Discard").clicked() {
                        let _ = std::fs::remove_file(&a);
                        self.autosave_offer = None;
                    }
                });
            });
        }
    }

    fn keyboard(&mut self, ctx: &egui::Context) {
        if ctx.wants_keyboard_input() || self.browser.open {
            return;
        }
        use egui::{Key, Modifiers};
        let fd = self.frame_dt();
        // redo first: Cmd+Z also matches Cmd+Shift+Z
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)) {
            self.redo();
        }
        let save_as = ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::S));
        let (prev_key, next_key) = ctx.input_mut(|i| (i.consume_key(Modifiers::NONE, Key::OpenBracket), i.consume_key(Modifiers::NONE, Key::CloseBracket)));
        if !ctx.wants_keyboard_input() {
            if prev_key {
                timeline::jump_any(self, -1);
            }
            if next_key {
                timeline::jump_any(self, 1);
            }
        }
        let (undo, save, open, play, home, end, back, fwd, back10, fwd10) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::COMMAND, Key::Z),
                i.consume_key(Modifiers::COMMAND, Key::S),
                i.consume_key(Modifiers::COMMAND, Key::O),
                i.consume_key(Modifiers::NONE, Key::Space),
                i.consume_key(Modifiers::NONE, Key::Home),
                i.consume_key(Modifiers::NONE, Key::End),
                i.consume_key(Modifiers::NONE, Key::Comma),
                i.consume_key(Modifiers::NONE, Key::Period),
                i.consume_key(Modifiers::SHIFT, Key::Comma),
                i.consume_key(Modifiers::SHIFT, Key::Period),
            )
        });
        if undo {
            self.undo();
        }
        if save_as {
            self.save_as();
        } else if save {
            self.save();
        }
        if open {
            self.browser.show();
        }
        if play {
            self.toggle_play();
        }
        let step = |s: &mut Self, dt: f32| {
            if s.playing.is_some() {
                s.toggle_play();
            }
            s.t = s.quantize(s.t + dt);
        };
        if home {
            step(self, -1e9);
        }
        if end {
            step(self, 1e9);
        }
        if back {
            step(self, -fd);
        }
        if fwd {
            step(self, fd);
        }
        if back10 {
            step(self, -10.0 * fd);
        }
        if fwd10 {
            step(self, 10.0 * fd);
        }
    }

    /// Render the scene as it is in the editor (saved or not) with `cutout render`.
    pub fn start_export(&mut self) {
        if projects::in_cover(self) {
            return projects::export_cover(self);
        }
        let stem = self.path.as_ref().and_then(|p| p.file_stem()).map_or("untitled".into(), |s| s.to_string_lossy().to_string());
        let dir = self.assets.root.join("renders/cutout");
        let _ = std::fs::create_dir_all(&dir);
        let tmp = dir.join(format!(".export_{stem}.json"));
        let o = self.export_opts.clone();
        let out = dir.join(format!("{stem}.{}", o.kind.ext()));
        if let Err(e) = self.scene.save(&tmp) {
            self.status = format!("export: {e}");
            return;
        }
        let bin = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("cutout"))).filter(|p| p.exists());
        let Some(bin) = bin else {
            self.status = "export: build the CLI first (cargo build --release -p cutout)".into();
            return;
        };
        match std::process::Command::new(bin).arg("render").arg(&tmp).arg(&out).args(o.args(&self.scene)).current_dir(&self.assets.root).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped()).spawn() {
            Ok(mut child) => {
                let log = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
                if let Some(mut err) = child.stderr.take() {
                    let log = log.clone();
                    std::thread::spawn(move || {
                        use std::io::Read;
                        let mut buf = [0u8; 512];
                        while let Ok(n) = err.read(&mut buf) {
                            if n == 0 {
                                break;
                            }
                            log.lock().unwrap().push_str(&String::from_utf8_lossy(&buf[..n]));
                        }
                    });
                }
                self.status = format!("exporting to {}", out.strip_prefix(&self.assets.root).unwrap_or(&out).display());
                self.export = Some(Export { child, out, tmp, log, progress: "0%".into() });
            }
            Err(e) => self.status = format!("export: {e}"),
        }
    }

    fn poll_export(&mut self, ctx: &egui::Context) {
        let Some(e) = &mut self.export else { return };
        {
            let log = e.log.lock().unwrap();
            if let Some(last) = log.rsplit(|c| c == '\r' || c == '\n').find(|l| l.contains("frame ")) {
                if let Some((a, b)) = last.trim().trim_start_matches("frame ").split_once('/') {
                    if let (Ok(a), Ok(b)) = (a.trim().parse::<f32>(), b.trim().parse::<f32>()) {
                        e.progress = format!("{:.0}%", 100.0 * a / b.max(1.0));
                    }
                }
            }
        }
        ctx.request_repaint_after(Duration::from_millis(200));
        if let Ok(Some(st)) = e.child.try_wait() {
            let _ = std::fs::remove_file(&e.tmp);
            let rel = e.out.strip_prefix(&self.assets.root).unwrap_or(&e.out).display().to_string();
            self.status = if st.success() {
                format!("exported {rel}")
            } else {
                let log = e.log.lock().unwrap();
                format!("export failed: {}", log.lines().last().unwrap_or("").trim())
            };
            if st.success() {
                let _ = std::process::Command::new("open").arg("-R").arg(&e.out).spawn();
            }
            self.export = None;
        }
    }

    pub fn toggle_play(&mut self) {
        let off = audio::offset(self);
        self.playing = match self.playing {
            Some(_) => {
                if let Some(a) = &self.audio {
                    a.stop();
                }
                self.t = self.quantize(self.t);
                None
            }
            None => {
                self.stats.reset();
                let t = if self.t >= self.scene.duration - 1e-3 { 0.0 } else { self.t };
                if let Some(a) = self.audio.as_ref().filter(|a| a.ready()) {
                    a.play(t, off);
                }
                Some((Instant::now(), t))
            }
        };
    }
}
