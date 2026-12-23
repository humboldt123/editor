//! Audio: decode the scene's track or voice take with ffmpeg (background
//! thread), play it through cpal in sync with the playhead, draw its waveform
//! and detected beats, and show caption words from words.json on the timeline.
//! Scenes with the mixer's fields (sounds, music, vo, …) play the full mix
//! instead, rendered by cutout_core::mix on a background thread whenever the
//! audio fields change (debounced), and swapped in without stopping playback.

use crate::App;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use eframe::egui::{self, pos2, vec2, Color32, Rect, Stroke};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
    summary: String,
}

struct Shared {
    playing: AtomicBool,
    /// Position in source frames, as f64 bits.
    pos: AtomicU64,
    /// What the output stream plays; replaced when a new mix arrives.
    samples: Mutex<Arc<Vec<f32>>>,
    /// Output frames the device has pulled while playing (diagnostics).
    pulled: AtomicU64,
    /// When the device last pulled, in µs since `base` (to interpolate the clock between callbacks).
    last_cb: AtomicU64,
    /// Length of the last callback's buffer, in µs.
    cb_len: AtomicU64,
    /// The output stream is up (it is opened on a thread of its own), or why it isn't.
    stream_on: AtomicBool,
    stream_err: Mutex<Option<String>>,
    base: Instant,
}

/// Results from a decode/mix thread, in order (a quick mix, then the full
/// one), and whether the thread is done.
#[derive(Default)]
struct SlotState {
    results: Vec<Result<Decoded, String>>,
    done: bool,
}
type Slot = Arc<Mutex<SlotState>>;

/// The mixer side of `Audio`: what was mixed last and when the fields changed.
struct MixState {
    cache: Arc<cutout_core::mix::Cache>,
    /// The audio fields of the scene the playing mix (or the one in flight) came from.
    key: String,
    /// Fields changed at this time and haven't been mixed yet.
    dirty: Option<Instant>,
    summary: String,
}

pub struct Audio {
    pub path: String,
    pending: Option<Slot>,
    data: Option<Decoded>,
    shared: Arc<Shared>,
    /// Keeps the output stream's thread (and so the stream) alive: dropped with the Audio.
    _stream: Option<std::sync::mpsc::Sender<()>>,
    pub error: Option<String>,
    mix: Option<MixState>,
}

fn decode(path: &std::path::Path) -> Result<Decoded, String> {
    Ok(analyze(decode_samples(path)?))
}

/// Interleaved stereo f32 at RATE.
fn decode_samples(path: &std::path::Path) -> Result<Vec<f32>, String> {
    let out = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-vn", "-f", "f32le", "-ac", "2", "-ar", &RATE.to_string(), "-"])
        .output()
        .map_err(|e| format!("ffmpeg: {e}"))?;
    if !out.status.success() {
        return Err(format!("ffmpeg could not decode {}: {}", path.display(), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(out.stdout.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
}

/// (min, max) of the mid signal per 1/BINS s.
fn peaks_of(samples: &[f32]) -> Vec<(f32, f32)> {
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
    peaks
}

/// Waveform peaks and beats for interleaved stereo at RATE.
fn analyze(samples: Vec<f32>) -> Decoded {
    let peaks = peaks_of(&samples);
    let beats = onsets(&samples);
    Decoded { samples: Arc::new(samples), peaks, beats, summary: String::new() }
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
        let slot: Slot = Default::default();
        let s2 = slot.clone();
        std::thread::spawn(move || {
            let r = decode(&abs);
            let mut g = s2.lock().unwrap();
            g.results.push(r);
            g.done = true;
        });
        let mut a = Audio { path, pending: Some(slot), data: None, shared: new_shared(), _stream: None, error: None, mix: None };
        a.start_stream();
        a
    }

    /// Mix mode: plays the scene's soundtrack, remixed as its audio fields change.
    pub fn mixer() -> Audio {
        let mix = MixState { cache: Arc::new(cutout_core::mix::Cache::new()), key: String::new(), dirty: None, summary: String::new() };
        let mut a = Audio { path: "mix".into(), pending: None, data: None, shared: new_shared(), _stream: None, error: None, mix: Some(mix) };
        a.start_stream();
        a
    }

    /// Open the output stream now, before there is anything to play: it is
    /// the playback clock from as soon as it's up (playing silence until the
    /// samples arrive, which then come in at the right place). Opening the
    /// device can take seconds (CoreAudio), and a cpal stream can't move
    /// between threads, so a thread of its own opens it and holds it until
    /// the Audio is dropped; until then playback runs on the wall clock.
    fn start_stream(&mut self) {
        let (keep, gone) = std::sync::mpsc::channel::<()>();
        let sh = self.shared.clone();
        let spawned = std::thread::Builder::new().name("cutout-audio-out".into()).spawn(move || {
            let t0 = Instant::now();
            match open_stream(&sh) {
                Ok(stream) => {
                    sh.stream_on.store(true, Ordering::Relaxed);
                    log::info!(target: "cutout::audio", "output stream up in {:.0} ms", t0.elapsed().as_secs_f32() * 1000.0);
                    // blocks until the Audio (the sender) is dropped
                    let _ = gone.recv();
                    sh.stream_on.store(false, Ordering::Relaxed);
                    drop(stream);
                }
                Err(e) => {
                    log::warn!("audio output: {e}");
                    *sh.stream_err.lock().unwrap() = Some(e);
                }
            }
        });
        match spawned {
            Ok(_) => self._stream = Some(keep),
            Err(e) => self.error = Some(format!("audio output thread: {e}")),
        }
    }
    pub fn is_mix(&self) -> bool {
        self.mix.is_some()
    }
    /// A mix is waiting for its debounce or being rendered.
    pub fn busy(&self) -> bool {
        self.pending.is_some() || self.mix.as_ref().is_some_and(|m| m.dirty.is_some())
    }
    /// One line about the last mix (levels, warnings).
    pub fn summary(&self) -> &str {
        self.mix.as_ref().map_or("", |m| m.summary.as_str())
    }

    /// Mix mode: note the scene's current audio fields; start a remix once
    /// they've been still for a moment and no mix is running.
    fn want_mix(&mut self, scene: &cutout_core::Scene, root: &std::path::Path) {
        let Some(m) = &mut self.mix else { return };
        let key = mix_key(scene);
        if key != m.key {
            m.key = key;
            m.dirty = Some(Instant::now());
        }
        let Some(since) = m.dirty else { return };
        // the first mix goes at once; edits wait until dragging pauses
        let wait = if self.data.is_none() { Duration::ZERO } else { Duration::from_millis(250) };
        if self.pending.is_some() || since.elapsed() < wait {
            return;
        }
        m.dirty = None;
        let slot: Slot = Default::default();
        let (s2, scene, root, cache) = (slot.clone(), scene.clone(), root.to_path_buf(), m.cache.clone());
        // nothing playing yet and the voice gets loudnorm (the slow part): mix
        // once without it first so there is sound sooner, then the real thing
        let quick = self.data.is_none() && scene.vo.as_ref().and_then(|v| v.normalize.as_ref()).is_some_and(|n| n.loudnorm.is_some());
        std::thread::spawn(move || {
            let run = |scene: &cutout_core::Scene, tag: &str| {
                let t0 = Instant::now();
                // its own threads: loudnorm's par_iter must not queue behind texture builds
                let r = mix_pool().install(|| mix_one(scene, &root, &cache));
                log::info!(target: "cutout::audio", "{tag} mix took {:.0} ms", t0.elapsed().as_secs_f32() * 1000.0);
                r
            };
            if quick {
                let mut q = scene.clone();
                if let Some(n) = q.vo.as_mut().and_then(|v| v.normalize.as_mut()) {
                    n.loudnorm = None;
                }
                if let Ok(mut d) = run(&q, "quick (no loudnorm)") {
                    d.summary = format!("{} (quick preview mix; loudnorm pass running)", d.summary);
                    s2.lock().unwrap().results.push(Ok(d));
                }
            }
            let r = run(&scene, "full");
            let mut g = s2.lock().unwrap();
            g.results.push(r);
            g.done = true;
        });
        self.pending = Some(slot);
    }

    /// Pick up the decoded audio when the thread is done. True when it just arrived.
    pub fn poll(&mut self) -> bool {
        if let Some(e) = self.shared.stream_err.lock().unwrap().take() {
            self.error = Some(e);
            return true;
        }
        let Some(slot) = &self.pending else { return false };
        let (got, done) = {
            let mut g = slot.lock().unwrap();
            (g.results.pop(), g.done)
        };
        if done {
            self.pending = None;
        }
        let Some(r) = got else { return false };
        match r {
            Ok(mut d) => {
                if let Some(m) = &mut self.mix {
                    m.summary = std::mem::take(&mut d.summary);
                }
                // swapped under the running stream: it carries on at its position
                *self.shared.samples.lock().unwrap() = d.samples.clone();
                log::info!(target: "cutout::audio", "{} arrived: {:.1} s of audio", self.path, d.samples.len() as f32 / 2.0 / RATE as f32);
                self.data = Some(d);
                if self.ready() {
                    self.error = None;
                }
                true
            }
            Err(e) => {
                log::warn!(target: "cutout::audio", "{e}");
                self.error = Some(e);
                true
            }
        }
    }
}

fn mix_pool() -> &'static rayon::ThreadPool {
    static P: std::sync::OnceLock<rayon::ThreadPool> = std::sync::OnceLock::new();
    P.get_or_init(|| rayon::ThreadPoolBuilder::new().num_threads(4).thread_name(|i| format!("cutout-mix-{i}")).build().expect("mix threads"))
}

/// One mix, analyzed for the waveform, with its summary line.
fn mix_one(scene: &cutout_core::Scene, root: &std::path::Path, cache: &cutout_core::mix::Cache) -> Result<Decoded, String> {
    let mx = cutout_core::mix::mix(scene, root, cache).map_err(|e| format!("{e:#}"))?;
    let st = &mx.stats;
    let mut line = format!("mix: peak {:.1} dBFS", st.peak_db);
    if scene.music.is_some() {
        line += &format!(", music {:.1} dB under speech, outro {:.1} dBFS", st.snr_db, st.outro_music_db);
    }
    if let Some(w) = mx.warnings.first() {
        line += &format!(" ({} warning{}: {w})", mx.warnings.len(), if mx.warnings.len() == 1 { "" } else { "s" });
    }
    let mut d = analyze(mx.samples);
    d.summary = line;
    Ok(d)
}

impl Audio {
    /// The output stream is running: it is the playback clock (whether or not
    /// the samples have arrived yet).
    pub fn ready(&self) -> bool {
        self.shared.stream_on.load(Ordering::Relaxed)
    }
    /// One line for the playback log: what's loaded and how much the device has pulled.
    pub fn describe(&self) -> String {
        let sh = &self.shared;
        format!(
            "audio: {}{}, device pulled {:.2} s, pos {:.2} s",
            if self.ready() { "stream on" } else { "NO STREAM" },
            if self.data.is_some() { "" } else if self.pending.is_some() { ", samples pending" } else { ", no samples" },
            sh.pulled.load(Ordering::Relaxed) as f64 / RATE as f64,
            f64::from_bits(sh.pos.load(Ordering::Relaxed)) / RATE as f64
        )
    }
    pub fn loading(&self) -> bool {
        self.pending.is_some()
    }
    pub fn beats(&self) -> &[f32] {
        self.data.as_ref().map_or(&[], |d| &d.beats)
    }

    /// Start playing from scene time t.
    pub fn play(&self, t: f32, offset: f32) {
        let pos = ((t + offset) as f64 * RATE as f64).max(-1e9);
        self.shared.pos.store(pos.to_bits(), Ordering::Relaxed);
        self.shared.last_cb.store(0, Ordering::Relaxed);
        self.shared.playing.store(true, Ordering::Relaxed);
    }
    pub fn has_samples(&self) -> bool {
        self.data.is_some()
    }
    pub fn is_playing(&self) -> bool {
        self.shared.playing.load(Ordering::Relaxed)
    }
    pub fn stop(&self) {
        self.shared.playing.store(false, Ordering::Relaxed);
    }
    /// Scene time the audio is at.
    /// Between callbacks the position is carried on by the wall clock (at
    /// most one buffer), so the picture moves every display frame.
    pub fn time(&self, offset: f32) -> f32 {
        let sh = &self.shared;
        let pos = f64::from_bits(sh.pos.load(Ordering::Relaxed)) / RATE as f64;
        let last = sh.last_cb.load(Ordering::Relaxed);
        let extra = if last == 0 || !sh.playing.load(Ordering::Relaxed) {
            0.0
        } else {
            let since = sh.base.elapsed().as_micros() as u64 - last.min(sh.base.elapsed().as_micros() as u64);
            since.min(sh.cb_len.load(Ordering::Relaxed)) as f64 / 1e6
        };
        (pos + extra) as f32 - offset
    }
}

fn open_stream(shared: &Arc<Shared>) -> Result<cpal::Stream, String> {
    let host = cpal::default_host();
    let dev = host.default_output_device().ok_or("no audio output device")?;
    let cfg = dev.default_output_config().map_err(|e| e.to_string())?;
    if cfg.sample_format() != cpal::SampleFormat::F32 {
        return Err(format!("audio output format {:?} not supported", cfg.sample_format()));
    }
    let config: cpal::StreamConfig = cfg.into();
    let ch = config.channels as usize;
    let rate = config.sample_rate.0;
    let step = RATE as f64 / rate as f64;
    log::info!(target: "cutout::audio", "output: {} ch at {} Hz ({:?})", ch, rate, config.buffer_size);
    let sh = shared.clone();
    let stream = dev
        .build_output_stream(
            &config,
            move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
                if !sh.playing.load(Ordering::Relaxed) {
                    out.iter_mut().for_each(|s| *s = 0.0);
                    return;
                }
                let n = (out.len() / ch.max(1)) as u64;
                sh.pulled.fetch_add((n as f64 * step) as u64, Ordering::Relaxed);
                sh.last_cb.store(sh.base.elapsed().as_micros() as u64, Ordering::Relaxed);
                sh.cb_len.store(n * 1_000_000 / rate as u64, Ordering::Relaxed);
                let data = sh.samples.lock().unwrap().clone();
                let frames = data.len() / 2;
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
    Ok(stream)
}

fn new_shared() -> Arc<Shared> {
    Arc::new(Shared {
        playing: AtomicBool::new(false),
        pos: AtomicU64::new(0),
        samples: Mutex::new(Arc::new(vec![])),
        pulled: AtomicU64::new(0),
        last_cb: AtomicU64::new(0),
        cb_len: AtomicU64::new(0),
        stream_on: AtomicBool::new(false),
        stream_err: Mutex::new(None),
        base: Instant::now(),
    })
}

/// Everything the mix depends on, as a string to compare between frames.
fn mix_key(s: &cutout_core::Scene) -> String {
    let clips: Vec<_> = s
        .layers
        .iter()
        .filter(|l| l.audio.is_some() || matches!(l.kind, cutout_core::LayerKind::Audio(_)))
        // the whole video spec: path, start, speed, clips and loop all move the audio
        .map(|l| (&l.kind, l.t_in, l.t_out, l.hidden, &l.audio))
        .collect();
    serde_json::to_string(&(s.duration, &s.audio, &s.sounds, &s.music, &s.vo, &s.master, &s.bed, clips)).unwrap_or_default()
}

type PeaksSlot = Arc<Mutex<Option<Result<Arc<Vec<(f32, f32)>>, String>>>>;

/// Waveform peaks of the files audio clips play, decoded once each on a
/// background thread (the clip draws empty until they arrive).
#[derive(Default)]
pub struct Waves {
    map: Mutex<std::collections::HashMap<std::path::PathBuf, PeaksSlot>>,
}
impl Waves {
    pub fn peaks(&self, abs: &std::path::Path, ctx: &egui::Context) -> Option<Arc<Vec<(f32, f32)>>> {
        let mut map = self.map.lock().unwrap();
        let slot = map.entry(abs.to_path_buf()).or_insert_with(|| {
            let slot: PeaksSlot = Arc::new(Mutex::new(None));
            let (s2, p, ctx) = (slot.clone(), abs.to_path_buf(), ctx.clone());
            std::thread::spawn(move || {
                let r = decode_samples(&p).map(|v| Arc::new(peaks_of(&v)));
                *s2.lock().unwrap() = Some(r);
                ctx.request_repaint();
            });
            slot
        });
        let got = slot.lock().unwrap();
        got.as_ref().and_then(|r| r.as_ref().ok().cloned())
    }
}

/// An audio clip's waveform inside its timeline box `r` (below the label
/// strip): the file's peaks through the clip's time mapping, scaled by its
/// level and fades.
pub fn paint_clip_wave(app: &App, p: &egui::Painter, l: &cutout_core::Layer, r: Rect, left: f32, col: Color32) {
    // an audio clip, or a video with its sound on
    let gain0;
    let (path, looped, cut, speed, gain, fades) = match &l.kind {
        cutout_core::LayerKind::Audio(a) => (&a.path, a.looped, !a.clips.is_empty(), a.speed, &a.gain_db, (a.fade_in, a.fade_out)),
        cutout_core::LayerKind::Baked(b) => {
            gain0 = cutout_core::Track::constant(l.audio.as_ref().map_or(0.0, |x| x.gain_db));
            (&b.path, b.looped, !b.clips.is_empty(), b.speed, &gain0, (0.0, 0.0))
        }
        _ => return,
    };
    let Some(peaks) = app.waves.peaks(&app.assets.resolve(path), p.ctx()) else { return };
    if peaks.is_empty() {
        return;
    }
    let tl = &app.tl;
    let (top, bot) = (r.min.y + 15.0, r.max.y - 1.0);
    if bot - top < 3.0 {
        return;
    }
    let (cy, hh) = ((top + bot) * 0.5, (bot - top) * 0.5);
    let clip = p.with_clip_rect(Rect::from_min_max(pos2(r.min.x.max(left), top), pos2(r.max.x, bot)).intersect(p.clip_rect()));
    let total = peaks.len() as f32 / BINS;
    let end = l.end(app.scene.duration);
    let mut x = r.min.x.max(left).max(p.clip_rect().min.x).floor();
    let x_end = r.max.x.min(p.clip_rect().max.x);
    while x < x_end {
        let t = tl.scroll_t + (x - left) / tl.pps;
        let t1 = t + 1.0 / tl.pps;
        if let Some(s0) = l.source_time(t) {
            let wrap = |s: f32| if looped && !cut && total > 0.0 { s.rem_euclid(total) } else { s };
            let s0 = wrap(s0);
            let s1 = l.source_time(t1).map(wrap).filter(|s1| *s1 >= s0 && *s1 - s0 < 4.0 * speed / tl.pps + 0.01).unwrap_or(s0 + speed / tl.pps);
            let (ba, bb) = ((s0 * BINS).floor().max(0.0) as usize, ((s1 * BINS).ceil() as usize).max((s0 * BINS).floor().max(0.0) as usize + 1));
            if ba < peaks.len() {
                let (mut lo, mut hi) = (0.0f32, 0.0f32);
                for &(pl, ph) in &peaks[ba..bb.min(peaks.len())] {
                    lo = lo.min(pl);
                    hi = hi.max(ph);
                }
                let mut g = 10f32.powf(gain.eval(t) / 20.0);
                if fades.0 > 0.0 {
                    g *= ((t - l.t_in) / fades.0).clamp(0.0, 1.0);
                }
                if fades.1 > 0.0 {
                    g *= ((end - t) / fades.1).clamp(0.0, 1.0);
                }
                let (lo, hi) = ((lo * g).max(-1.0), (hi * g).min(1.0));
                clip.line_segment([pos2(x, cy - hi * hh), pos2(x, cy - lo * hh + 0.5)], Stroke::new(1.0f32, col));
            }
        }
        x += 1.0;
    }
}

/// Scene time 0 in the playing buffer: the audio ref's offset, or 0 for the mix.
pub fn offset(app: &App) -> f32 {
    if app.audio.as_ref().is_some_and(|a| a.is_mix()) {
        0.0
    } else {
        app.scene.audio.as_ref().map_or(0.0, |a| a.offset)
    }
}

/// Keep `app.audio` and `app.words` in step with the scene's audio/words refs.
pub fn sync(app: &mut App) {
    let use_mix = cutout_core::mix::uses_mix(&app.scene);
    let want = if use_mix { Some("mix".to_string()) } else { app.scene.audio.as_ref().map(|a| a.path.clone()) };
    if use_mix != app.audio.as_ref().is_some_and(|a| a.is_mix()) || want.as_deref() != app.audio.as_ref().map(|a| a.path.as_str()) {
        if let Some(a) = &app.audio {
            a.stop();
        }
        app.audio = want.map(|p| {
            if use_mix {
                Audio::mixer()
            } else {
                let abs = app.assets.resolve(&p);
                Audio::load(p, abs)
            }
        });
    }
    if let Some(a) = &mut app.audio {
        a.want_mix(&app.scene, &app.assets.root);
        if a.poll() {
            app.beats = a.beats().to_vec();
            app.status = match &a.error {
                Some(e) => format!("audio: {e}"),
                None if a.is_mix() => a.summary().to_string(),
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
        let name = if a.is_mix() { "Mix" } else { a.path.rsplit('/').next().unwrap_or(&a.path) };
        let label = if a.is_mix() && a.busy() { format!("♪  {name} (mixing…)") } else if a.loading() { format!("♪  {name} (loading…)") } else if a.error.is_some() { format!("♪  {name} (error)") } else { format!("♪  {name}") };
        // the music's cover art (or a placeholder) in the header
        let music = if a.is_mix() { cutout_core::library::music_path(&app.scene).map(|m| m.to_string()) } else { Some(a.path.clone()) };
        let tx = match music {
            Some(m) => {
                let c = Rect::from_min_size(pos2(area.min.x + 8.0, r.min.y + 6.0), egui::vec2(AUDIO_H - 12.0, AUDIO_H - 12.0));
                crate::cover::paint(p, c, &app.assets.resolve(&m));
                c.max.x + 8.0
            }
            None => area.min.x + 10.0,
        };
        let head = p.with_clip_rect(Rect::from_min_max(pos2(area.min.x, r.min.y), pos2(left - 4.0, r.max.y)));
        head.text(pos2(tx, r.center().y), egui::Align2::LEFT_CENTER, label, small.clone(), Color32::from_gray(170));
        if let Some(d) = &a.data {
            let off = offset(app);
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
        // sound effects: a tick and a little flag per event (drag to retime)
        for (i, s) in app.scene.sounds.iter().enumerate() {
            let x = x_of(s.t);
            if x < left - 2.0 || x > r.max.x {
                continue;
            }
            let sel = app.tl.sound == Some(i);
            let col = if sel { crate::ACCENT } else { Color32::from_rgb(236, 170, 90) };
            clip.line_segment([pos2(x, r.min.y + 3.0), pos2(x, r.max.y - 3.0)], Stroke::new(if sel { 2.0f32 } else { 1.0 }, col));
            let flag = [pos2(x, r.min.y + 3.0), pos2(x + 6.0, r.min.y + 6.0), pos2(x, r.min.y + 9.0)];
            clip.add(egui::Shape::convex_polygon(flag.to_vec(), col, Stroke::NONE));
            if tl.pps > 60.0 {
                let name = s.path.rsplit('/').next().unwrap_or(&s.path);
                let name = name.rsplit_once('.').map_or(name, |n| n.0);
                clip.text(pos2(x + 3.0, r.max.y - 4.0), egui::Align2::LEFT_BOTTOM, name, egui::FontId::proportional(9.5), col.gamma_multiply(0.8));
            }
        }
        p.line_segment([pos2(area.min.x, r.max.y), pos2(area.max.x, r.max.y)], Stroke::new(1.0f32, Color32::from_rgb(20, 20, 22)));
    }
}

/// The sound effect marker under x on the audio row, if any.
pub fn sound_at(app: &App, left: f32, x: f32) -> Option<usize> {
    let x_of = |t: f32| left + (t - app.tl.scroll_t) * app.tl.pps;
    app.scene.sounds.iter().enumerate().map(|(i, s)| (i, (x_of(s.t) - x).abs())).filter(|(_, d)| *d <= 4.0).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(i, _)| i)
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
