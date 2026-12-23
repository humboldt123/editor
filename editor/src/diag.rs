//! Diagnostics: a small `log` logger (stderr + ~/Library/Logs/cutout-editor.log),
//! a panic hook that writes there too, and the hidden debug switches
//! CUTOUT_AUTOPLAY=1 (start playing once the scene is open) and
//! CUTOUT_QUIT_AFTER=<secs> (close the window after that long), so playback
//! can be exercised without anyone at the keyboard.
//!
//! eframe reports a failed frame with `log::error!` and then exits with code 0,
//! so without a logger the app just vanishes: this makes those visible.

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

struct Logger {
    file: Option<Mutex<std::fs::File>>,
    level: log::LevelFilter,
    t0: Instant,
}

static LOGGER: OnceLock<Logger> = OnceLock::new();

pub fn log_path() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    home.join("Library/Logs/cutout-editor.log")
}

impl log::Log for Logger {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= self.level && (m.level() <= log::Level::Warn || m.target().starts_with("cutout"))
    }
    fn log(&self, r: &log::Record) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let line = format!("[{:8.3}s {:5} {}] {}\n", self.t0.elapsed().as_secs_f32(), r.level(), r.target(), r.args());
        let _ = std::io::stderr().write_all(line.as_bytes());
        if let Some(f) = &self.file {
            if let Ok(mut f) = f.lock() {
                let _ = f.write_all(line.as_bytes());
            }
        }
    }
    fn flush(&self) {
        if let Some(f) = &self.file {
            if let Ok(mut f) = f.lock() {
                let _ = f.flush();
            }
        }
    }
}

/// Install the logger (warnings and errors from every crate; info from ours,
/// or everything at CUTOUT_LOG=debug) and the panic hook.
pub fn init() {
    let path = log_path();
    let _ = std::fs::create_dir_all(path.parent().unwrap());
    let file = std::fs::OpenOptions::new().create(true).write(true).truncate(true).open(&path).ok().map(Mutex::new);
    let level = match std::env::var("CUTOUT_LOG").as_deref() {
        Ok("debug") => log::LevelFilter::Debug,
        Ok("trace") => log::LevelFilter::Trace,
        Ok("warn") => log::LevelFilter::Warn,
        _ => log::LevelFilter::Info,
    };
    let lg = LOGGER.get_or_init(|| Logger { file, level, t0: Instant::now() });
    if log::set_logger(lg).is_ok() {
        log::set_max_level(level);
    }
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current().name().unwrap_or("unnamed").to_string();
        let bt = std::backtrace::Backtrace::force_capture();
        log::error!(target: "cutout::panic", "thread '{thread}' panicked: {info}\n{bt}");
        log::logger().flush();
        prev(info);
    }));
    log::info!(target: "cutout", "cutout-editor {} started; log at {}", env!("CARGO_PKG_VERSION"), path.display());
}

/// CUTOUT_AUTOPLAY=1: start playback as soon as a scene is open.
pub fn autoplay() -> bool {
    std::env::var("CUTOUT_AUTOPLAY").map_or(false, |v| !v.is_empty() && v != "0")
}

/// CUTOUT_QUIT_AFTER=<secs>: close the window after that many seconds.
pub fn quit_after() -> Option<f32> {
    std::env::var("CUTOUT_QUIT_AFTER").ok()?.parse().ok()
}

/// Per-second playback numbers, logged while playing (always cheap to keep).
#[derive(Default)]
pub struct PlayStats {
    since: Option<Instant>,
    /// UI frames (update calls) and stage draws this second.
    pub frames: u32,
    pub draws: u32,
    pub draw_ms: f32,
    pub update_max_ms: f32,
    /// Baked-layer source frames shown this second (first layer only), in order.
    pub shown: Vec<usize>,
    /// Draws where a video layer showed an older frame than the one wanted.
    pub dropped: u32,
    pub dropped_total: u64,
    pub t0: f32,
    /// Achieved stage fps over the last full second.
    pub fps: f32,
    /// Stage draws took longer than a 30 fps frame over the last second (Auto drops to 1/4).
    pub slow: bool,
}

impl PlayStats {
    pub fn reset(&mut self) {
        *self = PlayStats { dropped_total: self.dropped_total, slow: self.slow, ..Default::default() };
    }
    /// Log and restart the window once a second has passed. `extra` is appended.
    pub fn tick(&mut self, t: f32, extra: impl FnOnce() -> String) {
        let now = Instant::now();
        let Some(s) = self.since else {
            self.since = Some(now);
            self.t0 = t;
            return;
        };
        let el = now.duration_since(s).as_secs_f32();
        if el < 1.0 {
            return;
        }
        self.fps = self.draws as f32 / el;
        let dec = cutout_core::assets::DECODED.swap(0, std::sync::atomic::Ordering::Relaxed);
        let rst = cutout_core::assets::RESTARTS.swap(0, std::sync::atomic::Ordering::Relaxed);
        let span = match (self.shown.first(), self.shown.last()) {
            (Some(a), Some(b)) => {
                let mut d = self.shown.clone();
                d.dedup();
                format!("src frames {a}..{b} ({} distinct)", d.len())
            }
            _ => "no video".into(),
        };
        log::info!(
            target: "cutout::play",
            "t {:.2}->{:.2} ({:.2}x realtime) | ui {:.1}/s, stage {:.1} fps, draw {:.1} ms avg, worst frame {:.0} ms | {span}, {} stale draws ({} total), {dec} decoded ahead, {rst} ffmpeg starts | {}",
            self.t0,
            t,
            (t - self.t0) / el,
            self.frames as f32 / el,
            self.fps,
            if self.draws > 0 { self.draw_ms / self.draws as f32 } else { 0.0 },
            self.update_max_ms,
            self.dropped,
            self.dropped_total,
            extra()
        );
        if cutout_core::prof::on() {
            // CUTOUT_PROFILE=1: where this second's stage draws went
            log::info!(target: "cutout::prof", "t {:.2}: {} draws\n{}", t, self.draws, cutout_core::prof::take_report(self.draws as usize));
        }
        let avg = if self.draws > 0 { self.draw_ms / self.draws as f32 } else { 0.0 };
        // hysteresis: back to half once quarter-res frames are well under budget
        let slow = if self.slow { avg > 12.0 } else { avg > 30.0 };
        let (fps, total) = (self.fps, self.dropped_total);
        *self = PlayStats { since: Some(now), t0: t, fps, dropped_total: total, slow, ..Default::default() };
    }
}

/// CUTOUT_SHOT=<file.png>@<secs>: save a picture of the window then (testing).
pub struct Shot(Option<(PathBuf, Instant)>);
impl Default for Shot {
    fn default() -> Self {
        Shot(std::env::var("CUTOUT_SHOT").ok().and_then(|v| {
            let (p, s) = v.rsplit_once('@')?;
            Some((p.into(), Instant::now() + std::time::Duration::from_secs_f32(s.parse().ok()?)))
        }))
    }
}
impl Shot {
    pub fn tick(&mut self, ctx: &eframe::egui::Context) {
        use eframe::egui;
        let Some((p, at)) = &self.0 else { return };
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        let img = ctx.input(|i| i.events.iter().find_map(|e| if let egui::Event::Screenshot { image, .. } = e { Some(image.clone()) } else { None }));
        if let Some(c) = img {
            let bytes: Vec<u8> = c.pixels.iter().flat_map(|q| q.to_array()).collect();
            if let Some(b) = image::RgbaImage::from_raw(c.size[0] as u32, c.size[1] as u32, bytes) {
                let _ = b.save(p);
            }
            self.0 = None;
        } else if Instant::now() >= *at {
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
        }
    }
}

/// CUTOUT_MOUSE="2:700,600 2.1:down 2.5:500,600 2.9:up": a scripted mouse
/// (seconds after launch, window points), so dragging can be tested.
pub struct Mouse {
    t0: Instant,
    steps: std::collections::VecDeque<(f32, String)>,
    pos: eframe::egui::Pos2,
}
impl Default for Mouse {
    fn default() -> Self {
        let v = std::env::var("CUTOUT_MOUSE").unwrap_or_default();
        let steps = v.split_whitespace().filter_map(|s| s.split_once(':').and_then(|(t, a)| Some((t.parse().ok()?, a.to_string())))).collect();
        Mouse { t0: Instant::now(), steps, pos: Default::default() }
    }
}
impl Mouse {
    pub fn running(&self) -> bool {
        !self.steps.is_empty()
    }
    pub fn play(&mut self, raw: &mut eframe::egui::RawInput) {
        use eframe::egui::{pos2, Event, PointerButton};
        if self.steps.is_empty() {
            return;
        }
        // the real mouse stays out of it
        raw.events.retain(|e| !matches!(e, Event::PointerMoved(_) | Event::PointerButton { .. } | Event::PointerGone));
        // one step a frame, so none are swallowed
        if self.steps.front().is_some_and(|s| self.t0.elapsed().as_secs_f32() >= s.0) {
            let (_, a) = self.steps.pop_front().unwrap();
            if let Some((x, y)) = a.split_once(',') {
                self.pos = pos2(x.parse().unwrap_or(0.0), y.parse().unwrap_or(0.0));
            } else if let Some(k) = a.strip_prefix("key").and_then(eframe::egui::Key::from_name) {
                // "5:keyB"
                for pressed in [true, false] {
                    raw.events.push(Event::Key { key: k, physical_key: None, pressed, repeat: false, modifiers: Default::default() });
                }
            } else {
                raw.events.push(Event::PointerButton { pos: self.pos, button: PointerButton::Primary, pressed: a == "down", modifiers: Default::default() });
            }
        }
        raw.events.push(Event::PointerMoved(self.pos));
    }
}
