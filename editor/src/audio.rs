//! Audio: decode the scene's track or voice take with ffmpeg (background
//! thread), play it through cpal in sync with the playhead, draw its waveform
//! and detected beats, and show caption words from words.json on the timeline.

use crate::App;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use eframe::egui::{self, pos2, vec2, Color32, Rect, Stroke};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub const AUDIO_H: f32 = 46.0;
pub const WORDS_H: f32 = 24.0;
const RATE: u32 = 48000;
/// Peak bins per second for the waveform.
const BINS: f32 = 400.0;

pub struct Decoded {
    /// Interleaved stereo at RATE.
    samples: Arc<Vec<f32>>,
    peaks: Vec<(f32, f32)>,
    pub beats: Vec<f32>,
}

struct Shared {
    playing: AtomicBool,
    /// Position in source frames, as f64 bits.
    pos: AtomicU64,
}

pub struct Audio {
    pub path: String,
    pending: Option<Arc<Mutex<Option<Result<Decoded, String>>>>>,
    data: Option<Decoded>,
    shared: Arc<Shared>,
    stream: Option<cpal::Stream>,
    pub error: Option<String>,
}

fn decode(path: &std::path::Path) -> Result<Decoded, String> {
    let out = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-vn", "-f", "f32le", "-ac", "2", "-ar", &RATE.to_string(), "-"])
        .output()
        .map_err(|e| format!("ffmpeg: {e}"))?;
    if !out.status.success() {
        return Err(format!("ffmpeg could not decode {}: {}", path.display(), String::from_utf8_lossy(&out.stderr).trim()));
    }
    let samples: Vec<f32> = out.stdout.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    let frames = samples.len() / 2;
    let per = (RATE as f32 / BINS) as usize;
    let mut peaks = Vec::with_capacity(frames / per + 1);
    for c in samples.chunks(per * 2) {
        let (mut lo, mut hi) = (0.0f32, 0.0f32);
        for s in c.chunks_exact(2) {
            let m = (s[0] + s[1]) * 0.5;
            lo = lo.min(m);
            hi = hi.max(m);
        }
        peaks.push((lo, hi));
    }
    let beats = onsets(&samples);
    Ok(Decoded { samples: Arc::new(samples), peaks, beats })
}

/// Simple onset detector: rise in high-passed energy over its recent average,
/// peaks above a local threshold, at least 120 ms apart.
fn onsets(st: &[f32]) -> Vec<f32> {
    let hop = (RATE / 100) as usize; // 10 ms
    let n = st.len() / 2 / hop;
    let mut e = vec![0.0f32; n];
    let mut prev = 0.0f32;
    for (i, ev) in e.iter_mut().enumerate() {
        let mut acc = 0.0;
        for f in 0..hop {
            let k = (i * hop + f) * 2;
            let m = (st[k] + st[k + 1]) * 0.5;
            let d = m - prev; // first difference emphasises transients
            prev = m;
            acc += d * d;
        }
        *ev = (acc / hop as f32 + 1e-9).ln();
    }
    let mut nov = vec![0.0f32; n];
    for i in 1..n {
        let a = i.saturating_sub(8);
        let mean = e[a..i].iter().sum::<f32>() / (i - a) as f32;
        nov[i] = (e[i] - mean).max(0.0);
    }
    let mut out = vec![];
    let mut last = -1.0f32;
    for i in 1..n.saturating_sub(1) {
        let a = i.saturating_sub(50);
        let b = (i + 50).min(n);
        let w = &nov[a..b];
        let mean = w.iter().sum::<f32>() / w.len() as f32;
        let sd = (w.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / w.len() as f32).sqrt();
        let t = i as f32 * 0.01;
        if nov[i] > mean + 1.5 * sd && nov[i] > 1.0 && nov[i] >= nov[i - 1] && nov[i] >= nov[i + 1] && t - last > 0.12 {
            out.push(t);
            last = t;
        }
    }
    out
}

impl Audio {
    pub fn load(path: String, abs: std::path::PathBuf) -> Audio {
        let slot = Arc::new(Mutex::new(None));
        let s2 = slot.clone();
        std::thread::spawn(move || {
            let r = decode(&abs);
            *s2.lock().unwrap() = Some(r);
        });
        Audio { path, pending: Some(slot), data: None, shared: Arc::new(Shared { playing: AtomicBool::new(false), pos: AtomicU64::new(0) }), stream: None, error: None }
    }

    /// Pick up the decoded audio when the thread is done. True when it just arrived.
    pub fn poll(&mut self) -> bool {
        let Some(slot) = &self.pending else { return false };
        let Some(r) = slot.lock().unwrap().take() else { return false };
        self.pending = None;
        match r {
            Ok(d) => {
                self.data = Some(d);
                if let Err(e) = self.open_stream() {
                    self.error = Some(e);
                }
                true
            }
            Err(e) => {
                self.error = Some(e);
                true
            }
        }
    }

    pub fn ready(&self) -> bool {
        self.data.is_some() && self.stream.is_some()
    }
    pub fn loading(&self) -> bool {
        self.pending.is_some()
    }
    pub fn beats(&self) -> &[f32] {
        self.data.as_ref().map_or(&[], |d| &d.beats)
    }

    fn open_stream(&mut self) -> Result<(), String> {
        let data = self.data.as_ref().unwrap().samples.clone();
        let host = cpal::default_host();
        let dev = host.default_output_device().ok_or("no audio output device")?;
        let cfg = dev.default_output_config().map_err(|e| e.to_string())?;
        if cfg.sample_format() != cpal::SampleFormat::F32 {
            return Err(format!("audio output format {:?} not supported", cfg.sample_format()));
        }
        let config: cpal::StreamConfig = cfg.into();
        let ch = config.channels as usize;
        let step = RATE as f64 / config.sample_rate.0 as f64;
        let sh = self.shared.clone();
        let frames = data.len() / 2;
        let stream = dev
            .build_output_stream(
                &config,
                move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    if !sh.playing.load(Ordering::Relaxed) {
                        out.iter_mut().for_each(|s| *s = 0.0);
                        return;
                    }
                    let mut pos = f64::from_bits(sh.pos.load(Ordering::Relaxed));
                    for f in out.chunks_mut(ch) {
                        let i = pos.floor();
                        let fr = (pos - i) as f32;
                        let i = i as isize;
                        let get = |k: isize, c: usize| if k >= 0 && (k as usize) < frames { data[k as usize * 2 + c] } else { 0.0 };
                        let l = get(i, 0) * (1.0 - fr) + get(i + 1, 0) * fr;
                        let r = get(i, 1) * (1.0 - fr) + get(i + 1, 1) * fr;
                        for (c, s) in f.iter_mut().enumerate() {
                            *s = if c % 2 == 0 { l } else { r };
                        }
                        pos += step;
                    }
                    sh.pos.store(pos.to_bits(), Ordering::Relaxed);
                },
                |e| eprintln!("audio: {e}"),
                None,
            )
            .map_err(|e| e.to_string())?;
        stream.play().map_err(|e| e.to_string())?;
        self.stream = Some(stream);
        Ok(())
    }

    /// Start playing from scene time t.
    pub fn play(&self, t: f32, offset: f32) {
        let pos = ((t + offset) as f64 * RATE as f64).max(-1e9);
        self.shared.pos.store(pos.to_bits(), Ordering::Relaxed);
        self.shared.playing.store(true, Ordering::Relaxed);
    }
    pub fn stop(&self) {
        self.shared.playing.store(false, Ordering::Relaxed);
    }
    /// Scene time the audio is at.
    pub fn time(&self, offset: f32) -> f32 {
        (f64::from_bits(self.shared.pos.load(Ordering::Relaxed)) / RATE as f64) as f32 - offset
    }
}

/// Keep `app.audio` and `app.words` in step with the scene's audio/words refs.
pub fn sync(app: &mut App) {
    let want = app.scene.audio.as_ref().map(|a| a.path.clone());
    if want.as_deref() != app.audio.as_ref().map(|a| a.path.as_str()) {
        if let Some(a) = &app.audio {
            a.stop();
        }
        app.audio = want.map(|p| {
            let abs = app.assets.resolve(&p);
            Audio::load(p, abs)
        });
    }
    if let Some(a) = &mut app.audio {
        if a.poll() {
            app.beats = a.beats().to_vec();
            app.status = match &a.error {
                Some(e) => format!("audio: {e}"),
                None => format!("audio loaded: {} ({} beats found)", a.path, app.beats.len()),
            };
        }
    }
    let wkey = app.scene.words.as_ref().map(|w| (w.path.clone(), w.offset.to_bits()));
    if wkey != app.words_key {
        app.words_key = wkey.clone();
        app.words = match &app.scene.words {
            Some(w) => match cutout_core::words::load(&app.assets.resolve(&w.path), w.offset) {
                Ok(v) => v,
                Err(e) => {
                    app.status = format!("words: {e}");
                    vec![]
                }
            },
            None => vec![],
        };
    }
}

pub fn extra_rows_height(app: &App) -> f32 {
    let mut h = 0.0;
    if app.audio.is_some() {
        h += AUDIO_H;
    }
    if !app.words.is_empty() {
        h += WORDS_H;
    }
    h
}

/// Words and waveform rows under the ruler.
pub fn paint_rows(app: &App, p: &egui::Painter, area: Rect, left: f32, mut y: f32) {
    let tl = &app.tl;
    let x_of = |t: f32| left + (t - tl.scroll_t) * tl.pps;
    let small = egui::FontId::proportional(10.5);
    let clip = p.with_clip_rect(Rect::from_min_max(pos2(left, area.min.y), area.max));
    if !app.words.is_empty() {
        let r = Rect::from_min_max(pos2(area.min.x, y), pos2(area.max.x, y + WORDS_H));
        p.rect_filled(r, 0.0, Color32::from_rgb(24, 28, 30));
        p.text(pos2(area.min.x + 10.0, r.center().y), egui::Align2::LEFT_CENTER, format!("{}  Words", egui_phosphor::regular::SUBTITLES), small.clone(), Color32::from_gray(170));
        paint_words(app, &clip, left, area.max.x, y);
        y += WORDS_H;
    }
    if let Some(a) = &app.audio {
        let r = Rect::from_min_max(pos2(area.min.x, y), pos2(area.max.x, y + AUDIO_H));
        p.rect_filled(r, 0.0, Color32::from_rgb(26, 30, 32));
        let name = a.path.rsplit('/').next().unwrap_or(&a.path);
        let label = if a.loading() { format!("♪  {name} (loading…)") } else if a.error.is_some() { format!("♪  {name} (error)") } else { format!("♪  {name}") };
        p.text(pos2(area.min.x + 10.0, r.center().y), egui::Align2::LEFT_CENTER, label, small.clone(), Color32::from_gray(170));
        if let Some(d) = &a.data {
            let off = app.scene.audio.as_ref().map_or(0.0, |a| a.offset);
            let cy = r.center().y;
            let hh = AUDIO_H * 0.46;
            let col = Color32::from_rgb(90, 170, 180);
            let mut x = left.max(r.min.x);
            while x < r.max.x {
                let ta = tl.scroll_t + (x - left) / tl.pps + off;
                let tb = ta + 1.0 / tl.pps;
                let (ba, bb) = ((ta * BINS).floor().max(0.0) as usize, ((tb * BINS).ceil() as usize).max((ta * BINS).floor().max(0.0) as usize + 1));
                if ba < d.peaks.len() {
                    let (mut lo, mut hi) = (0.0f32, 0.0f32);
                    for &(l, h) in &d.peaks[ba..bb.min(d.peaks.len())] {
                        lo = lo.min(l);
                        hi = hi.max(h);
                    }
                    clip.line_segment([pos2(x, cy - hi * hh), pos2(x, cy - lo * hh + 0.5)], Stroke::new(1.0f32, col));
                }
                x += 1.0;
            }
            for b in &d.beats {
                let bx = x_of(b - off);
                if bx >= left && bx <= r.max.x {
                    clip.line_segment([pos2(bx, r.min.y), pos2(bx, r.min.y + 5.0)], Stroke::new(1.0f32, Color32::from_rgb(230, 200, 120)));
                }
            }
        }
        p.line_segment([pos2(area.min.x, r.max.y), pos2(area.max.x, r.max.y)], Stroke::new(1.0f32, Color32::from_rgb(20, 20, 22)));
    }
}

/// The transcript as a ribbon: words grouped into phrases at the pauses.
/// Zoomed out, a phrase is one pill with as much of its text as fits;
/// zoomed in far enough that every word fits its own time, the words sit at
/// their own starts. The spoken word gets an accent underline.
fn paint_words(app: &App, p: &egui::Painter, left: f32, right: f32, y: f32) {
    let tl = &app.tl;
    let x_of = |t: f32| left + (t - tl.scroll_t) * tl.pps;
    let font = egui::FontId::proportional(11.5);
    let words = &app.words;
    let (top, bot) = (y + 3.0, y + WORDS_H - 3.0);
    let mut k = 0;
    while k < words.len() {
        let mut e = k;
        while e + 1 < words.len() && words[e + 1].s - words[e].e < 0.18 {
            e += 1;
        }
        let (x0, x1) = (x_of(words[k].s), x_of(words[e].e));
        if x1 >= left && x0 <= right {
            let live = app.t >= words[k].s && app.t < words[e].e;
            let pill = Rect::from_min_max(pos2(x0, top), pos2(x1.max(x0 + 3.0), bot));
            p.rect_filled(pill, 4.0, if live { Color32::from_rgb(58, 50, 40) } else { Color32::from_rgb(40, 44, 46) });
            let pc = p.with_clip_rect(pill.shrink2(vec2(3.0, 0.0)).intersect(p.clip_rect()));
            let fits = (k..=e).all(|i| {
                let room = words.get(i + 1).filter(|_| i < e).map_or(words[i].e, |n| n.s) - words[i].s;
                p.layout_no_wrap(words[i].w.clone(), font.clone(), Color32::WHITE).size().x + 6.0 <= room * tl.pps
            });
            if fits {
                for i in k..=e {
                    let w = &words[i];
                    let now = app.t >= w.s && app.t < w.e;
                    let col = if now { Color32::WHITE } else if live && w.e <= app.t { Color32::from_gray(215) } else { Color32::from_gray(160) };
                    if i > k {
                        pc.line_segment([pos2(x_of(w.s), top + 5.0), pos2(x_of(w.s), bot - 5.0)], Stroke::new(1.0f32, Color32::from_white_alpha(22)));
                    }
                    pc.text(pos2(x_of(w.s) + 3.0, pill.center().y - 0.5), egui::Align2::LEFT_CENTER, &w.w, font.clone(), col);
                }
            } else {
                let text: Vec<&str> = words[k..=e].iter().map(|w| w.w.as_str()).collect();
                let mut job = egui::text::LayoutJob::simple_singleline(text.join(" "), font.clone(), if live { Color32::from_gray(225) } else { Color32::from_gray(165) });
                job.wrap = egui::text::TextWrapping { max_width: (pill.width() - 6.0).max(1.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
                let g = p.layout_job(job);
                if pill.width() > 14.0 {
                    pc.galley(pos2(pill.min.x.max(left) + 4.0, pill.center().y - g.size().y / 2.0), g, Color32::WHITE);
                }
            }
            for i in k..=e {
                let w = &words[i];
                let (a, b) = (x_of(w.s), x_of(w.e).max(x_of(w.s) + 2.0));
                if app.t >= w.s && app.t < w.e {
                    p.rect_filled(Rect::from_min_max(pos2(a, bot - 2.0), pos2(b, bot)), 1.0, crate::ACCENT);
                }
                if tl.word == Some(i) {
                    p.rect_stroke(Rect::from_min_max(pos2(a, top), pos2(b, bot)), 3.0, Stroke::new(1.5f32, crate::ACCENT), egui::StrokeKind::Inside);
                }
            }
        }
        k = e + 1;
    }
}
