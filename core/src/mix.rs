//! The soundtrack: sound effects, a synced music bed that ducks under the
//! voice, the voice bus and a master limiter, mixed from the scene's audio
//! fields into stereo f32 at 48 kHz. A port of the reels repo's
//! `music_mix.py` and `draft_reel.py mix_vo_sfx`, shared by `cutout render`,
//! `cutout mix` and the editor's playback.
//!
//! Sources are decoded with an ffmpeg subprocess (`-f f32le`) and cached.

use crate::anim::Track;
use crate::dsp::{self, Sos};
use crate::loudnorm;
use crate::media::PtsMap;
use crate::scene::{LayerKind, Scene};
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const SR: u32 = 48000;
const SRF: f64 = SR as f64;

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}
fn is_false(b: &bool) -> bool {
    !*b
}
fn is_true(b: &bool) -> bool {
    *b
}
fn yes() -> bool {
    true
}
fn zero_track() -> Track<f32> {
    Track::constant(0.0)
}
fn is_zero_track(t: &Track<f32>) -> bool {
    t.keys.len() == 1 && t.is_const(&0.0)
}

// ---------------------------------------------------------------- scene fields

/// A sound effect at scene time `t` (draft_reel.py `put`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Sound {
    pub path: String,
    pub t: f32,
    /// Peak level in dBFS when `norm` is peak (the default), else plain gain.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub gain_db: f32,
    #[serde(default, skip_serializing_if = "Norm::is_peak")]
    pub norm: Norm,
    /// Put the sound's loudest sample (not its start) at `t`: hits land on the beat.
    #[serde(default, skip_serializing_if = "is_false")]
    pub align_peak: bool,
    /// Cut the sound to this many seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<f32>,
    #[serde(default = "d_sfx_fade", skip_serializing_if = "is_sfx_fade")]
    pub fade_in: f32,
    #[serde(default = "d_sfx_fade", skip_serializing_if = "is_sfx_fade")]
    pub fade_out: f32,
}
fn d_sfx_fade() -> f32 {
    0.02
}
fn is_sfx_fade(v: &f32) -> bool {
    *v == 0.02
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Norm {
    /// Scale so the loudest sample sits at `gain_db` dBFS.
    #[default]
    Peak,
    /// Use the file's own level, times `gain_db`.
    None,
}
impl Norm {
    pub fn is_peak(&self) -> bool {
        *self == Norm::Peak
    }
}

/// A music bed (music_mix.py), lined up on the scene and mixed under the voice.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Music {
    pub path: String,
    /// Seconds into the file (source time) that play at scene time 0.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub offset: f32,
    /// Tape speed: 1.02 plays 2% faster and higher, like a turntable.
    #[serde(default = "d_one", skip_serializing_if = "is_one")]
    pub speed: f32,
    /// Level in dB over time, on top of the duck calibration: lifts, dips, mutes.
    #[serde(default = "zero_track", skip_serializing_if = "is_zero_track")]
    pub gain_db: Track<f32>,
    #[serde(default = "d_mfade_in")]
    pub fade_in: f32,
    #[serde(default = "d_mfade_out")]
    pub fade_out: f32,
    /// Shape of the fade-out.
    #[serde(default, skip_serializing_if = "FadeCurve::is_cosine")]
    pub curve: FadeCurve,
    /// Outro swell: from `t`, over `ramp`, bring the music up to `target_db`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swell: Option<Swell>,
    /// Duck under the voice (and SFX), with a vocal-pocket EQ while it talks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duck: Option<Duck>,
    #[serde(default, skip_serializing_if = "Stereo::is_default")]
    pub stereo: Stereo,
    /// Start the track over (from `offset`) if it runs out before the scene ends.
    #[serde(default = "yes", skip_serializing_if = "is_true", rename = "loop")]
    pub looped: bool,
}
fn d_one() -> f32 {
    1.0
}
fn is_one(v: &f32) -> bool {
    *v == 1.0
}
fn d_mfade_in() -> f32 {
    0.06
}
fn d_mfade_out() -> f32 {
    1.65
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum FadeCurve {
    #[default]
    Cosine,
    Linear,
}
impl FadeCurve {
    pub fn is_cosine(&self) -> bool {
        *self == FadeCurve::Cosine
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Swell {
    pub t: f32,
    #[serde(default = "d_swell_ramp")]
    pub ramp: f32,
    /// Music RMS (dBFS) to reach at the end; the boost stays within 3..11.5 dB.
    #[serde(default = "d_swell_target")]
    pub target_db: f32,
}
fn d_swell_ramp() -> f32 {
    0.8
}
fn d_swell_target() -> f32 {
    -15.3
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Duck {
    /// How far the music dips while the voice is on.
    #[serde(default = "d_depth")]
    pub depth_db: f32,
    #[serde(default = "d_attack")]
    pub attack: f32,
    #[serde(default = "d_release")]
    pub release: f32,
    /// Set the music's base level so speech sits this many dB over it. None: the file's own level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snr_db: Option<f32>,
    /// Peaking EQ bands [hz, db, q] carved out of the music under speech (run forward and back, so twice as deep).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pocket: Vec<[f32; 3]>,
    /// How much of the pocketed music replaces the full one under speech.
    #[serde(default = "d_pocket_depth")]
    pub pocket_depth: f32,
    /// Scene spans [t0, t1] where someone talks. Only these duck (SFX tails don't); empty: everywhere.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spans: Vec<[f32; 2]>,
    /// With no voice recorded yet (a draft), pretend speech at this dBFS fills the spans.
    #[serde(default = "d_draft_vo", skip_serializing_if = "is_draft_vo")]
    pub draft_vo_db: f32,
    /// What the duck listens to: the voice and SFX (music_mix.py) or the voice alone (sfx_mix.py).
    #[serde(default, skip_serializing_if = "DuckKey::is_default")]
    pub key: DuckKey,
    /// Listen through a 130-4200 Hz band-pass (music_mix.py); off: full band (sfx_mix.py).
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub bandpass: bool,
    /// Key level (dBFS RMS per 5 ms) where the duck starts; it's full `range_db` above that.
    #[serde(default = "d_duck_thresh", skip_serializing_if = "is_duck_thresh")]
    pub threshold_db: f32,
    #[serde(default = "d_duck_range", skip_serializing_if = "is_duck_range")]
    pub range_db: f32,
}
fn d_duck_thresh() -> f32 {
    -40.0
}
fn is_duck_thresh(v: &f32) -> bool {
    *v == -40.0
}
fn d_duck_range() -> f32 {
    18.0
}
fn is_duck_range(v: &f32) -> bool {
    *v == 18.0
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum DuckKey {
    #[default]
    #[serde(rename = "vo+sfx")]
    VoSfx,
    #[serde(rename = "vo")]
    Vo,
}
impl DuckKey {
    pub fn is_default(&self) -> bool {
        *self == DuckKey::VoSfx
    }
}
fn d_depth() -> f32 {
    3.4
}
fn d_attack() -> f32 {
    0.03
}
fn d_release() -> f32 {
    0.24
}
fn d_pocket_depth() -> f32 {
    0.85
}
fn d_draft_vo() -> f32 {
    -14.8
}
fn is_draft_vo(v: &f32) -> bool {
    *v == -14.8
}
impl Default for Duck {
    fn default() -> Self {
        Duck { depth_db: d_depth(), attack: d_attack(), release: d_release(), snr_db: Some(15.5), pocket: vec![[550.0, -2.5, 1.0], [1400.0, -3.5, 0.85]], pocket_depth: d_pocket_depth(), spans: vec![], draft_vo_db: d_draft_vo(), key: DuckKey::VoSfx, bandpass: true, threshold_db: d_duck_thresh(), range_db: d_duck_range() }
    }
}

/// Mid/side treatment: sub-`highpass` rumble cut from the mid, mono below
/// `split` Hz, native side above it times `width`, plus a Haas copy of the
/// mid delayed `haas_ms` (auto: 0.23 for narrow tracks, else 0.0138).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Stereo {
    #[serde(default = "d_width")]
    pub width: f32,
    #[serde(default = "d_haas_ms")]
    pub haas_ms: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub haas: Option<f32>,
    #[serde(default = "d_hp45")]
    pub highpass: f32,
    #[serde(default = "d_split")]
    pub split: f32,
}
fn d_width() -> f32 {
    1.08
}
fn d_haas_ms() -> f32 {
    7.5
}
fn d_hp45() -> f32 {
    45.0
}
fn d_split() -> f32 {
    350.0
}
impl Default for Stereo {
    fn default() -> Self {
        Stereo { width: d_width(), haas_ms: d_haas_ms(), haas: None, highpass: d_hp45(), split: d_split() }
    }
}
impl Stereo {
    pub fn is_default(&self) -> bool {
        *self == Stereo::default()
    }
}

/// The voice bus: the scene `audio` plus every layer's clip audio.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct VoBus {
    /// High-pass in Hz (0: off).
    #[serde(default = "d_vo_hp")]
    pub highpass: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normalize: Option<VoNorm>,
}
fn d_vo_hp() -> f32 {
    80.0
}
impl Default for VoBus {
    fn default() -> Self {
        VoBus { highpass: d_vo_hp(), normalize: Some(VoNorm { rms_db: Some(-18.0), lufs: None, loudnorm: None }) }
    }
}

/// A static gain, one of: RMS of the non-silent samples to `rms_db` dBFS
/// (draft_reel), or integrated loudness to `lufs`; then, optionally, ffmpeg's
/// dynamic `loudnorm` (talking_head/edit.py and draft_reel's take mode ran
/// `loudnorm=I=-14:TP=-1.5` on the voice).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct VoNorm {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rms_db: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lufs: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loudnorm: Option<Loudnorm>,
}

/// ffmpeg `loudnorm` (one pass, dynamic) on the voice bus, measured as mono
/// when the bus is (it is for a mono take). With `sfx` the sound effects go
/// through it too (draft_reel mixed them in before loudnorm); else they're
/// added after (edit.py + sfx_mix.py). The bus runs to the end of the last
/// voice clip (with `sfx`, to the end of the scene), like the Python graphs.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Loudnorm {
    #[serde(rename = "I", alias = "i", default = "d_ln_i")]
    pub i: f32,
    #[serde(rename = "TP", alias = "tp", default = "d_ln_tp")]
    pub tp: f32,
    #[serde(rename = "LRA", alias = "lra", default = "d_ln_lra")]
    pub lra: f32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub sfx: bool,
}
fn d_ln_i() -> f32 {
    -24.0
}
fn d_ln_tp() -> f32 {
    -2.0
}
fn d_ln_lra() -> f32 {
    7.0
}
impl Default for Loudnorm {
    fn default() -> Self {
        Loudnorm { i: -14.0, tp: -1.5, lra: 7.0, sfx: false }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Master {
    /// True-peak ceiling of the limiter, dBFS.
    #[serde(default = "d_limiter")]
    pub limiter_db: f32,
    /// The limiter's design; without it, music_mix.py's true-peak limiter at `limiter_db`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limiter: Option<Limiter>,
    /// AAC bitrate for `cutout render`.
    #[serde(default = "d_bitrate")]
    pub bitrate: String,
}
fn d_limiter() -> f32 {
    -2.1
}
fn d_bitrate() -> String {
    "256k".into()
}
impl Default for Master {
    fn default() -> Self {
        Master { limiter_db: d_limiter(), limiter: None, bitrate: d_bitrate() }
    }
}

/// The master limiter. `true_peak` (music_mix.py): 2x-oversampled peaks, a
/// Hann-smoothed attack across the look-ahead, release at a 2 kHz control
/// rate; it holds the ceiling. `sample_peak` (sfx_mix.py): the running max of
/// sample peaks over `lookahead_ms`, followed per sample by a one-pole gain
/// (`attack_ms` down, `release_ms` up), so fast peaks can poke through a little.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Limiter {
    /// dBFS; default: the master's `limiter_db`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ceiling_db: Option<f32>,
    #[serde(default)]
    pub mode: LimiterMode,
    #[serde(default = "d_look_ms")]
    pub lookahead_ms: f32,
    /// `sample_peak` only.
    #[serde(default = "d_att_ms")]
    pub attack_ms: f32,
    #[serde(default = "d_rel_ms")]
    pub release_ms: f32,
}
fn d_look_ms() -> f32 {
    2.0
}
fn d_att_ms() -> f32 {
    1.0
}
fn d_rel_ms() -> f32 {
    80.0
}
impl Default for Limiter {
    fn default() -> Self {
        Limiter { ceiling_db: None, mode: LimiterMode::TruePeak, lookahead_ms: d_look_ms(), attack_ms: d_att_ms(), release_ms: d_rel_ms() }
    }
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum LimiterMode {
    #[default]
    TruePeak,
    SamplePeak,
}

/// Room tone looped under everything at a fixed RMS (when there's no music).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Bed {
    pub path: String,
    #[serde(default = "d_bed_db")]
    pub rms_db: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fade_in: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fade_out: f32,
}
fn d_bed_db() -> f32 {
    -38.0
}

/// A layer's own sound (a video clip's audio), into the voice bus.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct LayerAudio {
    /// Silence the clip's audio but keep its settings (a detached clip's
    /// video is muted this way: its sound plays from the audio layer).
    #[serde(default, skip_serializing_if = "is_false")]
    pub mute: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub gain_db: f32,
    /// Linear fade at both cut edges, seconds.
    #[serde(default = "d_clip_fade")]
    pub fade: f32,
    /// Fade in at each cut instead of `fade` (edit.py: 0.01).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_in: Option<f32>,
    /// Fade out at each cut instead of `fade`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_out: Option<f32>,
}
impl LayerAudio {
    pub fn fades(&self) -> (f32, f32) {
        (self.fade_in.unwrap_or(self.fade), self.fade_out.unwrap_or(self.fade))
    }
}
fn d_clip_fade() -> f32 {
    0.012
}
impl Default for LayerAudio {
    fn default() -> Self {
        LayerAudio { mute: false, gain_db: 0.0, fade: d_clip_fade(), fade_in: None, fade_out: None }
    }
}

/// Which bus an audio layer plays into.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Bus {
    /// The voice bus, with the scene `audio` and video clip audio: high-pass,
    /// levelling and loudnorm from `vo`, and the key the music ducks under.
    #[default]
    Vo,
    /// With the sound effects: after the voice levelling (through loudnorm
    /// with `loudnorm.sfx`), part of the duck key unless it is `"vo"`.
    Sfx,
    /// Next to the music bed: ducked with it under the voice when the
    /// scene's `music` has a `duck`.
    Music,
}
impl Bus {
    pub const ALL: [Bus; 3] = [Bus::Vo, Bus::Sfx, Bus::Music];
    pub fn label(&self) -> &'static str {
        match self {
            Bus::Vo => "Voice",
            Bus::Sfx => "Sound effects",
            Bus::Music => "Music",
        }
    }
}

/// An audio clip on the timeline (`"type": "audio"`): a sound file placed
/// like a video layer (`in`/`out`, `start`, `speed`, `clips`, `loop` map
/// scene time to the file the same way, see `media.rs`), with a keyframeable
/// level, head and tail fades, and the bus it plays into.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AudioSpec {
    pub path: String,
    /// Seconds into the file (or the clip list) at the layer's `in` time.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub start: f32,
    /// Playback rate (tape speed: pitch follows).
    #[serde(default = "d_one", skip_serializing_if = "is_one")]
    pub speed: f32,
    /// Pieces of the file laid back to back, source seconds (as on video).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clips: Vec<crate::media::Clip>,
    #[serde(default, skip_serializing_if = "is_false", rename = "loop")]
    pub looped: bool,
    #[serde(default)]
    pub bus: Bus,
    /// Level in dB (keyframeable).
    #[serde(default = "zero_track", skip_serializing_if = "is_zero_track")]
    pub gain_db: Track<f32>,
    /// Fade in from the layer's `in`, seconds.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fade_in: f32,
    /// Fade out to the layer's `out`, seconds.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fade_out: f32,
    /// Short linear fades at every piece edge (each cut in `clips`, and the
    /// clip's ends): one number, or `[in, out]`. Same as a video's `audio.fade`.
    #[serde(default = "d_cut_fade", skip_serializing_if = "is_cut_fade")]
    pub cut_fade: CutFade,
}
fn d_cut_fade() -> CutFade {
    CutFade::Both(d_clip_fade())
}
fn is_cut_fade(c: &CutFade) -> bool {
    *c == d_cut_fade()
}

/// One fade for both edges of each piece, or `[in, out]`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum CutFade {
    Both(f32),
    InOut([f32; 2]),
}
impl CutFade {
    pub fn fades(&self) -> (f32, f32) {
        match *self {
            CutFade::Both(f) => (f, f),
            CutFade::InOut([a, b]) => (a, b),
        }
    }
    /// One number while they match, two once they differ.
    pub fn from_fades(fi: f32, fo: f32) -> CutFade {
        if fi == fo {
            CutFade::Both(fi)
        } else {
            CutFade::InOut([fi, fo])
        }
    }
}

impl AudioSpec {
    pub fn new(path: String, bus: Bus) -> AudioSpec {
        AudioSpec { path, start: 0.0, speed: 1.0, clips: vec![], looped: false, bus, gain_db: zero_track(), fade_in: 0.0, fade_out: 0.0, cut_fade: d_cut_fade() }
    }
}

/// Does the scene use the mixer? If not, `cutout render` muxes `audio` the old way.
pub fn uses_mix(s: &Scene) -> bool {
    !s.sounds.is_empty() || s.music.is_some() || s.vo.is_some() || s.master.is_some() || s.bed.is_some() || s.layers.iter().any(|l| l.audio.is_some() || matches!(l.kind, LayerKind::Audio(_)))
}

// ---------------------------------------------------------------- decoding

type Stereo64 = (Vec<f64>, Vec<f64>);

/// Decoded sources, kept between mixes (the editor remixes on every change).
#[derive(Default)]
pub struct Cache {
    map: Mutex<HashMap<String, Arc<Vec<f32>>>>,
    pts: Mutex<HashMap<PathBuf, Option<Arc<PtsMap>>>>,
    /// The last loudnorm run: (hash of its input and settings, output). The
    /// editor remixes on every change; the voice rarely changes with it.
    ln: Mutex<Option<(u64, Arc<Stereo64>)>>,
}
impl Cache {
    pub fn new() -> Cache {
        Cache::default()
    }

    /// loudnorm over a voice bus (mono when both sides match), memoized on its input.
    fn loudnorm(&self, l: &[f64], r: &[f64], p: loudnorm::Params) -> (Vec<f64>, Vec<f64>) {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for v in l.iter().chain(r.iter()).chain([p.i, p.lra, p.tp].iter()) {
            v.to_bits().hash(&mut h);
        }
        l.len().hash(&mut h);
        let key = h.finish();
        if let Some((k, v)) = self.ln.lock().unwrap().as_ref() {
            if *k == key {
                return (v.0.clone(), v.1.clone());
            }
        }
        let out = if l == r {
            let mut ch = vec![l.to_vec()];
            loudnorm::process(&mut ch, SRF, p);
            let m = ch.pop().unwrap();
            (m.clone(), m)
        } else {
            let mut ch = vec![l.to_vec(), r.to_vec()];
            loudnorm::process(&mut ch, SRF, p);
            let rr = ch.pop().unwrap();
            (ch.pop().unwrap(), rr)
        };
        *self.ln.lock().unwrap() = Some((key, Arc::new(out.clone())));
        out
    }
    fn get(&self, key: String, f: impl FnOnce() -> Result<Vec<f32>>) -> Result<Arc<Vec<f32>>> {
        if let Some(v) = self.map.lock().unwrap().get(&key) {
            return Ok(v.clone());
        }
        let v = Arc::new(f()?);
        self.map.lock().unwrap().insert(key, v.clone());
        Ok(v)
    }
}

/// Run ffmpeg and read interleaved stereo f32 at SR from its stdout.
fn ffmpeg_stereo(pre: &[String], path: &Path, post: &[String]) -> Result<Vec<f32>> {
    let out = std::process::Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error"])
        .args(pre)
        .arg("-i")
        .arg(path)
        .args(post)
        .args(["-vn", "-f", "f32le", "-ac", "2", "-ar", &SR.to_string(), "-"])
        .output()
        .context("running ffmpeg (is it installed?)")?;
    if !out.status.success() {
        bail!("ffmpeg could not decode {}: {}", path.display(), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(out.stdout.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
}

fn sample_rate(path: &Path) -> Result<f64> {
    let out = std::process::Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "a:0", "-show_entries", "stream=sample_rate", "-of", "csv=p=0"])
        .arg(path)
        .output()
        .context("running ffprobe")?;
    let s = String::from_utf8_lossy(&out.stdout);
    s.trim().parse::<f64>().map_err(|_| anyhow!("{} has no audio stream", path.display()))
}

/// The file's timestamp map, probed once (None: its timestamps don't jump).
fn pts_map(cache: &Cache, path: &Path) -> Result<Option<Arc<PtsMap>>> {
    if let Some(m) = cache.pts.lock().unwrap().get(path) {
        return Ok(m.clone());
    }
    let m = PtsMap::probe(path, SRF)?.map(Arc::new);
    cache.pts.lock().unwrap().insert(path.to_path_buf(), m.clone());
    Ok(m)
}

/// The whole file, stereo at SR.
fn decode_file(cache: &Cache, path: &Path) -> Result<Arc<Vec<f32>>> {
    cache.get(format!("file:{}", path.display()), || {
        if !path.is_file() {
            bail!("{} not found", path.display());
        }
        ffmpeg_stereo(&[], path, &[])
    })
}

// ---------------------------------------------------------------- the mix

#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub voice: bool,
    pub draft: bool,
    pub vo_active_db: f64,
    pub base_db: f64,
    pub speech_music_db: f64,
    pub snr_db: f64,
    pub outro_music_db: f64,
    pub swell_boost_db: f64,
    pub peak_db: f64,
    pub limited: bool,
}

pub struct Mixed {
    /// Interleaved stereo at SR, exactly the scene's duration.
    pub samples: Vec<f32>,
    pub stats: Stats,
    pub warnings: Vec<String>,
}

fn db(x: f64) -> f64 {
    20.0 * x.max(1e-12).log10()
}
fn undb(d: f64) -> f64 {
    10f64.powf(d / 20.0)
}
/// numpy linspace(a, b, n)[i]
fn lin(a: f64, b: f64, n: usize, i: usize) -> f64 {
    if n <= 1 {
        a
    } else {
        a + (b - a) * i as f64 / (n - 1) as f64
    }
}

/// Edge fades in samples: `fade` = (in, out), each at most half the piece.
fn edge_gain(j: usize, len: usize, fade: (usize, usize)) -> f64 {
    let (ki, ko) = (fade.0.min(len / 2), fade.1.min(len / 2));
    let mut g = 1.0;
    if ki > 0 && j < ki {
        g *= lin(0.0, 1.0, ki, j);
    }
    if ko > 0 && j >= len - ko {
        g *= lin(1.0, 0.0, ko, j - (len - ko));
    }
    g
}

/// Add stereo `src` (interleaved) into l/r starting at output sample `at`
/// (negative: skip the head), `len` frames, with linear edge fades and gain.
#[allow(clippy::too_many_arguments)]
fn place(l: &mut [f64], r: &mut [f64], src: &[f32], src_from: i64, at: i64, len: usize, fade: (usize, usize), gain: f64) {
    let frames = src.len() as i64 / 2;
    let n = l.len() as i64;
    for j in 0..len {
        let (o, s) = (at + j as i64, src_from + j as i64);
        if o < 0 || o >= n || s < 0 || s >= frames {
            continue;
        }
        let g = gain * edge_gain(j, len, fade);
        l[o as usize] += src[s as usize * 2] as f64 * g;
        r[o as usize] += src[s as usize * 2 + 1] as f64 * g;
    }
}

/// As `place`, but reading the source at `rate` source samples per output
/// sample from fractional source sample `src_from` (tape speed: pitch follows,
/// like the picture), linearly interpolated.
#[allow(clippy::too_many_arguments)]
fn place_rate(l: &mut [f64], r: &mut [f64], src: &[f32], src_from: f64, rate: f64, at: i64, len: usize, fade: (usize, usize), gain: f64) {
    let frames = src.len() as i64 / 2;
    let n = l.len() as i64;
    for j in 0..len {
        let o = at + j as i64;
        let pos = src_from + j as f64 * rate;
        let s = pos.floor() as i64;
        if o < 0 || o >= n || s < 0 || s >= frames {
            continue;
        }
        let f = pos - s as f64;
        let s1 = (s + 1).min(frames - 1);
        let g = gain * edge_gain(j, len, fade);
        let (a, b) = (s as usize * 2, s1 as usize * 2);
        l[o as usize] += (src[a] as f64 * (1.0 - f) + src[b] as f64 * f) * g;
        r[o as usize] += (src[a + 1] as f64 * (1.0 - f) + src[b + 1] as f64 * f) * g;
    }
}

/// Add a file-playing layer's audio into l/r through its time mapping
/// (`source_spans`: clip list, speed, in/out), one linear piece per span with
/// its own edge fades. Returns the output sample where the last piece ends.
#[allow(clippy::too_many_arguments)]
fn place_spans(l: &mut [f64], r: &mut [f64], layer: &crate::scene::Layer, duration: f32, src: &[f32], pts: Option<&PtsMap>, fade: (usize, usize), g: f64, warnings: &mut Vec<String>) -> usize {
    let n = l.len();
    let at_src = |t: f64| pts.map_or(t * SRF, |m| m.index(t, SRF));
    let mut end = 0usize;
    for sp in layer.source_spans(layer.t_in, layer.end(duration)) {
        if sp.rate <= 0.0 {
            warnings.push(format!("{}: audio can't play at speed {}", layer.id, sp.rate));
            break;
        }
        let at = (sp.t0 * SRF).round() as i64;
        let len = ((sp.t1 * SRF).round() - (sp.t0 * SRF).round()).max(0.0) as usize;
        if (sp.rate - 1.0).abs() < 1e-6 {
            // the source sample a cut starts on is truncated, like draft_reel's int(s * SR) (edit.py's
            // millisecond cuts are whole samples either way); the micro-epsilon absorbs float noise
            place(l, r, src, (at_src(sp.src) + 1e-6).floor() as i64, at, len, fade, g);
        } else {
            place_rate(l, r, src, at_src(sp.src), sp.rate, at, len, fade, g);
        }
        end = end.max((at.max(0) as usize + len).min(n));
    }
    end
}

/// Mix the scene's soundtrack. `root` resolves relative paths.
pub fn mix(scene: &Scene, root: &Path, cache: &Cache) -> Result<Mixed> {
    let resolve = |p: &str| -> PathBuf {
        let pb = PathBuf::from(p);
        if pb.is_absolute() {
            pb
        } else {
            root.join(pb)
        }
    };
    let n = (scene.duration as f64 * SRF).round().max(1.0) as usize;
    let mut warnings = vec![];
    let mut stats = Stats::default();

    // ---- voice bus: the scene audio and clip audio
    let (mut vl, mut vr) = (vec![0.0f64; n], vec![0.0f64; n]);
    // where the last voice ends: a loudnorm bus stops there, like the Python concat
    let mut vo_end = 0usize;
    if let Some(a) = &scene.audio {
        match decode_file(cache, &resolve(&a.path)) {
            Ok(src) => {
                let off = (a.offset as f64 * SRF).round() as i64;
                place(&mut vl, &mut vr, &src, off.max(0), (-off).max(0), n, (0, 0), 1.0);
                vo_end = vo_end.max(((src.len() / 2) as i64 - off).clamp(0, n as i64) as usize);
                stats.voice = true;
            }
            Err(e) => warnings.push(format!("audio: {e:#}")),
        }
    }
    // the sound-effects bus (stereo: audio layers on it keep their image; sounds are centered)
    let (mut sl, mut sr) = (vec![0.0f64; n], vec![0.0f64; n]);
    // audio layers on the music bus, ducked with the bed below
    let mut music_clips: Option<(Vec<f64>, Vec<f64>)> = None;
    for layer in &scene.layers {
        if layer.hidden {
            continue;
        }
        if let LayerKind::Audio(a) = &layer.kind {
            let p = resolve(&a.path);
            let src = match decode_file(cache, &p) {
                Ok(v) => v,
                Err(e) => {
                    warnings.push(format!("{}: {e:#}", layer.id));
                    continue;
                }
            };
            let pts = match pts_map(cache, &p) {
                Ok(m) => m,
                Err(e) => {
                    warnings.push(format!("{}: {e:#}", layer.id));
                    None
                }
            };
            let (fi, fo) = a.cut_fade.fades();
            let fade = ((fi.max(0.0) as f64 * SRF) as usize, (fo.max(0.0) as f64 * SRF) as usize);
            let (bl, br) = match a.bus {
                Bus::Vo => (&mut vl, &mut vr),
                Bus::Sfx => (&mut sl, &mut sr),
                Bus::Music => {
                    let mc = music_clips.get_or_insert_with(|| (vec![0.0; n], vec![0.0; n]));
                    (&mut mc.0, &mut mc.1)
                }
            };
            let plain = !a.gain_db.is_animated() && !a.gain_db.has_expr() && a.fade_in <= 0.0 && a.fade_out <= 0.0;
            let end = if plain {
                // a constant level: exactly what the same video clip's audio would add
                place_spans(bl, br, layer, scene.duration, &src, pts.as_deref(), fade, undb(a.gain_db.keys[0].v as f64), &mut warnings)
            } else {
                let (mut tl, mut tr) = (vec![0.0f64; n], vec![0.0f64; n]);
                let end = place_spans(&mut tl, &mut tr, layer, scene.duration, &src, pts.as_deref(), fade, 1.0, &mut warnings);
                let (t0, t1) = (layer.t_in as f64, layer.end(scene.duration) as f64);
                let a0 = ((t0 * SRF).round().max(0.0) as usize).min(n);
                for i in a0..end {
                    let t = i as f64 / SRF;
                    let mut g = undb(a.gain_db.eval(t as f32) as f64);
                    if a.fade_in > 0.0 {
                        g *= ((t - t0) / a.fade_in as f64).clamp(0.0, 1.0);
                    }
                    if a.fade_out > 0.0 {
                        g *= ((t1 - t) / a.fade_out as f64).clamp(0.0, 1.0);
                    }
                    bl[i] += tl[i] * g;
                    br[i] += tr[i] * g;
                }
                end
            };
            if a.bus == Bus::Vo {
                vo_end = vo_end.max(end);
                stats.voice = true;
            }
            continue;
        }
        let Some(la) = &layer.audio else { continue };
        if la.mute {
            continue;
        }
        let LayerKind::Baked(b) = &layer.kind else {
            // TODO(comp audio): a comp's own soundtrack (its scene audio and
            // clip audio, mixed by `mix` on the sub-scene) could be placed here
            // through `layer.source_spans` like video audio below; until then
            // comps are silent.
            warnings.push(format!("{}: only video (baked) layers have audio", layer.id));
            continue;
        };
        let p = resolve(&b.path);
        if p.is_dir() {
            warnings.push(format!("{}: {} is a frame folder, it has no audio", layer.id, b.path));
            continue;
        }
        match decode_file(cache, &p) {
            Ok(src) => {
                // the clip list, speed and in/out, as the picture plays them:
                // one linear piece of source per span, each with its own edge fades
                // (a cut between clips is a short fade out and in, not a click)
                let (fi, fo) = la.fades();
                let fade = ((fi.max(0.0) as f64 * SRF) as usize, (fo.max(0.0) as f64 * SRF) as usize);
                let g = undb(la.gain_db as f64);
                // source time -> decoded sample by timestamp when the file's timestamps jump
                let pts = match pts_map(cache, &p) {
                    Ok(m) => m,
                    Err(e) => {
                        warnings.push(format!("{}: {e:#}", layer.id));
                        None
                    }
                };
                let end = place_spans(&mut vl, &mut vr, layer, scene.duration, &src, pts.as_deref(), fade, g, &mut warnings);
                vo_end = vo_end.max(end);
                stats.voice = true;
            }
            Err(e) => warnings.push(format!("{}: {e:#}", layer.id)),
        }
    }
    if let (Some(vo), true) = (&scene.vo, stats.voice) {
        if vo.highpass > 0.0 {
            let hp = [dsp::butter_hp(vo.highpass as f64, SRF)];
            dsp::filter(&hp, &mut vl);
            dsp::filter(&hp, &mut vr);
        }
        if let Some(nm) = &vo.normalize {
            let g = if let Some(target) = nm.lufs {
                let l = dsp::integrated_lufs(&[&vl, &vr], SRF);
                (l > -69.0).then(|| undb(target as f64 - l))
            } else if let Some(target) = nm.rms_db {
                let (mut s, mut c) = (0.0, 0usize);
                for i in 0..n {
                    let m = 0.5 * (vl[i] + vr[i]);
                    if m.abs() > 1e-4 {
                        s += m * m;
                        c += 1;
                    }
                }
                (c > 0).then(|| undb(target as f64) / ((s / c as f64).sqrt() + 1e-9))
            } else {
                None
            };
            if let Some(g) = g {
                vl.iter_mut().chain(vr.iter_mut()).for_each(|v| *v *= g);
            }
        }
    }

    // ---- sound effects (mono, centered)
    for s in &scene.sounds {
        let src = match decode_file(cache, &resolve(&s.path)) {
            Ok(v) => v,
            Err(e) => {
                warnings.push(format!("sound at {:.2}s: {e:#}", s.t));
                continue;
            }
        };
        let mut a: Vec<f64> = src.chunks_exact(2).map(|c| 0.5 * (c[0] as f64 + c[1] as f64)).collect();
        if let Some(len) = s.length {
            a.truncate((len as f64 * SRF) as usize);
        }
        let g = match s.norm {
            Norm::Peak => undb(s.gain_db as f64) / (a.iter().fold(0.0f64, |m, v| m.max(v.abs())) + 1e-9),
            Norm::None => undb(s.gain_db as f64),
        };
        a.iter_mut().for_each(|v| *v *= g);
        let len = a.len();
        for (fade, head) in [(s.fade_in, true), (s.fade_out, false)] {
            let k = ((fade as f64 * SRF) as usize).min(len / 2);
            for j in 0..k {
                if head {
                    a[j] *= lin(0.0, 1.0, k, j);
                } else {
                    a[len - k + j] *= lin(1.0, 0.0, k, j);
                }
            }
        }
        let pk = if s.align_peak { a.iter().enumerate().fold((0, 0.0f64), |b, (i, v)| if v.abs() > b.1 { (i, v.abs()) } else { b }).0 as f64 / SRF } else { 0.0 };
        let st = ((s.t as f64 - pk) * SRF) as i64;
        for (j, v) in a.iter().enumerate() {
            let o = st + j as i64;
            if o >= 0 && (o as usize) < n {
                sl[o as usize] += v;
                sr[o as usize] += v;
            }
        }
    }

    // ---- dynamic loudness (ffmpeg loudnorm) on the voice, or on voice + SFX
    if let (Some(ln), true) = (scene.vo.as_ref().and_then(|v| v.normalize.as_ref()).and_then(|nm| nm.loudnorm.as_ref()), stats.voice) {
        let end = if ln.sfx { n } else { vo_end };
        if ln.sfx {
            // draft_reel wrote voice + SFX to a 16-bit WAV before loudnorm: they clip at full scale
            for i in 0..n {
                vl[i] = (vl[i] + sl[i]).clamp(-1.0, 1.0);
                vr[i] = (vr[i] + sr[i]).clamp(-1.0, 1.0);
            }
            sl.iter_mut().chain(sr.iter_mut()).for_each(|v| *v = 0.0);
        }
        if end > 0 {
            let p = loudnorm::Params { i: ln.i as f64, lra: ln.lra as f64, tp: ln.tp as f64 };
            let (al, ar) = cache.loudnorm(&vl[..end], &vr[..end], p);
            vl[..end].copy_from_slice(&al);
            vr[..end].copy_from_slice(&ar);
        }
    }

    // centered voice + SFX
    let (mut l, mut r): (Vec<f64>, Vec<f64>) = ((0..n).map(|i| vl[i] + sl[i]).collect(), (0..n).map(|i| vr[i] + sr[i]).collect());
    let key_sfx = scene.music.as_ref().and_then(|m| m.duck.as_ref()).is_none_or(|d| d.key == DuckKey::VoSfx);
    // (sounds alone are centered: 0.5 * (x + x) is x exactly)
    let center_mono: Vec<f64> = (0..n).map(|i| 0.5 * (vl[i] + vr[i]) + if key_sfx { 0.5 * (sl[i] + sr[i]) } else { 0.0 }).collect();
    drop((vl, vr, sl, sr));

    // ---- music
    let mut duck_db: Option<Vec<f64>> = None;
    if let Some(m) = &scene.music {
        match music_bus(m, &resolve(&m.path), &center_mono, stats.voice, n, cache, &mut stats, &mut duck_db) {
            Ok((ml, mr)) => {
                for i in 0..n {
                    l[i] += ml[i];
                    r[i] += mr[i];
                }
            }
            Err(e) => warnings.push(format!("music: {e:#}")),
        }
    }
    // music-bus audio layers: ducked as the bed is (its duck depth, not its level calibration)
    if let Some((cl, cr)) = music_clips {
        for i in 0..n {
            let g = duck_db.as_ref().map_or(1.0, |d| undb(d[i]));
            l[i] += cl[i] * g;
            r[i] += cr[i] * g;
        }
    }

    // ---- room tone
    if let Some(b) = &scene.bed {
        match decode_file(cache, &resolve(&b.path)) {
            Ok(src) => {
                let mono: Vec<f64> = src.chunks_exact(2).map(|c| 0.5 * (c[0] as f64 + c[1] as f64)).collect();
                if !mono.is_empty() {
                    let rms = (mono.iter().map(|v| v * v).sum::<f64>() / mono.len() as f64).sqrt();
                    let g = undb(b.rms_db as f64) / (rms + 1e-9);
                    let (fi, fo) = (((b.fade_in as f64 * SRF) as usize).min(n / 4), ((b.fade_out as f64 * SRF) as usize).min(n / 2));
                    for i in 0..n {
                        let mut v = mono[i % mono.len()] * g;
                        if i < fi {
                            v *= lin(0.0, 1.0, fi, i);
                        }
                        if i + fo >= n && fo > 0 {
                            v *= lin(1.0, 0.0, fo, i + fo - n);
                        }
                        l[i] += v;
                        r[i] += v;
                    }
                }
            }
            Err(e) => warnings.push(format!("bed: {e:#}")),
        }
    }

    // ---- master limiter: music_mix.py's true-peak one (2 ms lookahead, 80 ms release) unless set
    let master = scene.master.clone().unwrap_or_default();
    let lim = master.limiter.clone().unwrap_or_default();
    let ceiling = undb(lim.ceiling_db.unwrap_or(master.limiter_db) as f64);
    stats.limited = match lim.mode {
        LimiterMode::TruePeak => limit(&mut l, &mut r, ceiling, lim.lookahead_ms as f64 / 1000.0, lim.release_ms as f64 / 1000.0),
        LimiterMode::SamplePeak => limit_sample_peak(&mut l, &mut r, ceiling, lim.lookahead_ms as f64 / 1000.0, lim.attack_ms as f64 / 1000.0, lim.release_ms as f64 / 1000.0),
    };
    let peak = l.iter().chain(r.iter()).fold(0.0f64, |a, v| a.max(v.abs()));
    stats.peak_db = db(peak);

    let mut samples = Vec::with_capacity(n * 2);
    for i in 0..n {
        samples.push(l[i].clamp(-1.0, 1.0) as f32);
        samples.push(r[i].clamp(-1.0, 1.0) as f32);
    }
    Ok(Mixed { samples, stats, warnings })
}

/// The music bus, stereo, already ducked, levelled and faded.
/// `duck_out` gets the duck's dip in dB per sample (for music-bus audio layers).
#[allow(clippy::too_many_arguments)]
fn music_bus(m: &Music, path: &Path, center: &[f64], has_voice: bool, n: usize, cache: &Cache, stats: &mut Stats, duck_out: &mut Option<Vec<f64>>) -> Result<(Vec<f64>, Vec<f64>)> {
    if !path.is_file() {
        bail!("{} not found", path.display());
    }
    let speed = (m.speed as f64).clamp(0.25, 4.0);
    let dur = n as f64 / SRF;
    let need = dur + 2.5;
    // tape speed: claim the samples run at rate*speed, then resample (asetrate + aresample)
    let rate = sample_rate(path)?;
    let key = format!("music:{}:{}:{}:{}", path.display(), m.offset, speed, need);
    let src = cache.get(key, || {
        ffmpeg_stereo(
            &["-ss".into(), format!("{:.4}", m.offset.max(0.0))],
            path,
            &["-t".into(), format!("{:.3}", need / speed.min(1.0)), "-af".into(), format!("asetrate={:.3},aresample={SR}", rate * speed)],
        )
    })?;
    let frames = src.len() / 2;
    if frames == 0 {
        bail!("{} decoded to nothing (offset past the end?)", path.display());
    }
    let get = |i: usize, c: usize| -> f64 {
        if i < frames {
            src[i * 2 + c] as f64
        } else if m.looped {
            src[(i % frames) * 2 + c] as f64
        } else {
            0.0
        }
    };

    // ---- mid/side stage
    let st = &m.stereo;
    let mid_raw: Vec<f64> = (0..n).map(|i| 0.5 * (get(i, 0) + get(i, 1))).collect();
    let side_raw: Vec<f64> = (0..n).map(|i| 0.5 * (get(i, 0) - get(i, 1))).collect();
    let mid = if st.highpass > 0.0 { dsp::filtfilt(&[dsp::butter_hp(st.highpass as f64, SRF)], &mid_raw) } else { mid_raw };
    let split = (st.split as f64).max(20.0);
    let mid_low = dsp::filtfilt(&[dsp::butter_lp(split, SRF)], &mid);
    let mid_hi: Vec<f64> = mid.iter().zip(&mid_low).map(|(a, b)| a - b).collect();
    let side_hi = dsp::filtfilt(&[dsp::butter_hp(split, SRF)], &side_raw);
    drop(side_raw);
    let rms = |x: &[f64]| (x.iter().map(|v| v * v).sum::<f64>() / x.len().max(1) as f64 + 1e-12).sqrt();
    let narrow = rms(&side_hi) < 0.18 * rms(&mid_hi);
    let (w, hz) = match st.haas {
        Some(h) => (st.width as f64, h as f64),
        None if narrow => (1.0, 0.23),
        None => (st.width as f64, 0.06 * 0.23),
    };
    let d = (st.haas_ms as f64 / 1000.0 * SRF) as usize;
    let side: Vec<f64> = (0..n).map(|i| w * side_hi[i] + if i >= d && d > 0 { hz * mid_hi[i - d] } else { 0.0 }).collect();
    let full_l: Vec<f64> = (0..n).map(|i| mid[i] + side[i]).collect();
    let full_r: Vec<f64> = (0..n).map(|i| mid[i] - side[i]).collect();
    drop((mid, mid_low, mid_hi, side_hi, side));
    let pow_half = |l: &[f64], r: &[f64], mask: Option<&[bool]>| -> f64 {
        // music_mix.py measures sqrt(0.5 * mean(x**2)) over both channels
        let (mut s, mut c) = (0.0, 0usize);
        for i in 0..l.len() {
            if mask.map_or(true, |mk| mk[i]) {
                s += l[i] * l[i] + r[i] * r[i];
                c += 2;
            }
        }
        db((0.5 * s / c.max(1) as f64 + 1e-12).sqrt())
    };

    // ---- ducking: speech-band envelope of the center, gated to the spoken spans
    let mut gain_db = vec![0.0f64; n];
    let (mut ml, mut mr);
    let mut speech_mask: Option<Vec<bool>> = None;
    if let Some(dk) = &m.duck {
        let gate = speech_gate(&dk.spans, n);
        let bp: [Sos; 2] = [dsp::butter_hp(130.0, SRF), dsp::butter_lp(4200.0, SRF)];
        let keyed = if dk.bandpass { dsp::filtfilt(&bp, center) } else { center.to_vec() };
        let speech: Vec<f64> = keyed.iter().zip(&gate).map(|(a, g)| a * g).collect();
        drop(keyed);
        let (thr, range) = (dk.threshold_db as f64, (dk.range_db as f64).max(0.1));
        let hop = 240;
        let n_env = n.div_ceil(hop);
        let (att, rel) = ((-(hop as f64) / (dk.attack.max(1e-4) as f64 * SRF)).exp(), (-(hop as f64) / (dk.release.max(1e-4) as f64 * SRF)).exp());
        let mut env = vec![0.0f64; n_env];
        let mut prev = 0.0;
        for (k, e) in env.iter_mut().enumerate() {
            let blk = &speech[k * hop..((k + 1) * hop).min(n)];
            let r = (blk.iter().map(|v| v * v).sum::<f64>() / hop as f64).sqrt();
            let x = ((db(r + 1e-9) - thr) / range).clamp(0.0, 1.0);
            let c = if x > prev { att } else { rel };
            prev = c * prev + (1.0 - c) * x;
            *e = prev;
        }
        let mut vo_env: Vec<f64> = (0..n)
            .map(|i| {
                let k = i / hop;
                if k + 1 >= n_env {
                    env[n_env - 1]
                } else {
                    let f = (i % hop) as f64 / hop as f64;
                    env[k] * (1.0 - f) + env[k + 1] * f
                }
            })
            .collect();
        let mut mask: Vec<bool> = vo_env.iter().map(|&e| e > 0.45).collect();
        let any = |m: &[bool]| m.iter().any(|&b| b);
        let rms_where = |x: &[f64], mk: Option<&[bool]>| {
            let (mut s, mut c) = (0.0, 0usize);
            for i in 0..x.len() {
                if mk.map_or(true, |m| m[i]) {
                    s += x[i] * x[i];
                    c += 1;
                }
            }
            (s / c.max(1) as f64 + 1e-12).sqrt()
        };
        let mut vo_db = db(if any(&mask) { rms_where(center, Some(&mask)) } else { rms_where(center, None) });
        if !has_voice && vo_db < -26.0 && gate.iter().any(|&g| g > 0.5) {
            // draft: no voice yet, so duck as if nominal speech filled the spans
            vo_env = gate.iter().map(|g| 0.78 * g).collect();
            mask = gate.iter().map(|&g| g > 0.5).collect();
            vo_db = dk.draft_vo_db as f64;
            stats.draft = true;
        }
        stats.vo_active_db = vo_db;
        let pocket: Vec<Sos> = dk.pocket.iter().map(|b| dsp::peaking(b[0] as f64, b[1] as f64, b[2] as f64, SRF)).collect();
        let (pl, pr) = if pocket.is_empty() { (full_l.clone(), full_r.clone()) } else { (dsp::filtfilt(&pocket, &full_l), dsp::filtfilt(&pocket, &full_r)) };
        let depth = dk.pocket_depth as f64;
        ml = (0..n).map(|i| full_l[i] * (1.0 - depth * vo_env[i]) + pl[i] * depth * vo_env[i]).collect::<Vec<_>>();
        mr = (0..n).map(|i| full_r[i] * (1.0 - depth * vo_env[i]) + pr[i] * depth * vo_env[i]).collect::<Vec<_>>();
        let has_mask = any(&mask);
        let pock_db = pow_half(&pl, &pr, has_mask.then_some(&mask[..]));
        let mean_env = if has_mask { mask.iter().zip(&vo_env).filter(|(m, _)| **m).map(|(_, e)| e).sum::<f64>() / mask.iter().filter(|m| **m).count() as f64 } else { 0.8 };
        let base = match dk.snr_db {
            Some(snr) => (vo_db - snr as f64) - pock_db + dk.depth_db as f64 * mean_env,
            None => 0.0,
        };
        stats.base_db = base;
        for i in 0..n {
            gain_db[i] = base - dk.depth_db as f64 * vo_env[i];
        }
        *duck_out = Some(vo_env.iter().map(|e| -(dk.depth_db as f64) * e).collect());
        speech_mask = has_mask.then_some(mask);
    } else {
        ml = full_l.clone();
        mr = full_r.clone();
    }

    // ---- level over time (keyframes), swell, fades
    if m.gain_db.is_animated() {
        for (i, g) in gain_db.iter_mut().enumerate() {
            *g += m.gain_db.eval(i as f32 / SR as f32) as f64;
        }
    } else {
        let c = m.gain_db.keys[0].v as f64;
        gain_db.iter_mut().for_each(|g| *g += c);
    }
    let nf_in = ((m.fade_in as f64 * SRF) as usize).min(n / 4);
    let nf_out = ((m.fade_out as f64 * SRF) as usize).min(n / 3);
    let mut tail = None;
    if let Some(sw) = &m.swell {
        let ramp = (sw.ramp as f64).max(0.05);
        let pre_fade = ((0.5 * SRF) as i64).max(n as i64 - ((nf_out / 2) as i64).max((0.35 * SRF) as i64));
        let i0 = (pre_fade - (0.15 * SRF) as i64).min((((sw.t as f64 + 0.65 * ramp) * SRF) as i64).max(0)).clamp(0, n as i64 - 1) as usize;
        let i1 = ((i0 as i64 + (0.10 * SRF) as i64).max(pre_fade) as usize).clamp(i0 + 1, n);
        let tail_db = pow_half(&full_l[i0..i1], &full_r[i0..i1], None);
        let mut g: Vec<f64> = gain_db[i0..i1].to_vec();
        g.sort_by(f64::total_cmp);
        let med = if g.len() % 2 == 1 { g[g.len() / 2] } else { 0.5 * (g[g.len() / 2 - 1] + g[g.len() / 2]) };
        let boost = (sw.target_db as f64 - (med + tail_db)).clamp(3.0, 11.5);
        stats.swell_boost_db = boost;
        for (i, gd) in gain_db.iter_mut().enumerate() {
            let x = ((i as f64 / SRF - sw.t as f64) / ramp).clamp(0.0, 1.0);
            *gd += boost * x * x * (3.0 - 2.0 * x);
        }
        tail = Some((i0, i1));
    }
    for i in 0..n {
        let mut g = undb(gain_db[i]);
        if i < nf_in {
            g *= lin(0.0, 1.0, nf_in, i);
        }
        if nf_out > 0 && i + nf_out >= n {
            let x = lin(0.0, 1.0, nf_out, i + nf_out - n);
            g *= match m.curve {
                FadeCurve::Cosine => 0.5 * (1.0 + (std::f64::consts::PI * x).cos()),
                FadeCurve::Linear => 1.0 - x,
            };
        }
        ml[i] *= g;
        mr[i] *= g;
    }
    stats.speech_music_db = match &speech_mask {
        Some(mk) => pow_half(&ml, &mr, Some(mk)),
        None => -99.0,
    };
    stats.snr_db = stats.vo_active_db - stats.speech_music_db;
    stats.outro_music_db = match tail {
        Some((a, b)) => pow_half(&ml[a..b], &mr[a..b], None),
        None => stats.speech_music_db,
    };
    Ok((ml, mr))
}

/// 0..1 gate over the spoken spans with 40 ms Hann-smoothed edges (music_mix.py `build_speech_gate`).
fn speech_gate(spans: &[[f32; 2]], n: usize) -> Vec<f64> {
    if spans.is_empty() {
        return vec![1.0; n];
    }
    let mut ivs: Vec<(usize, usize)> = spans.iter().map(|s| (((s[0].max(0.0) as f64) * SRF) as usize, (((s[1] as f64) * SRF) as usize).min(n))).filter(|(a, b)| b > a).collect();
    ivs.sort();
    let mut merged: Vec<(usize, usize)> = vec![];
    for (a, b) in ivs {
        match merged.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    // convolving a 0/1 signal with a kernel: sum of the kernel over each interval's reach
    let win = (0.04 * SRF) as usize;
    let k = dsp::hann_kernel(2 * win + 1);
    let mut cum = vec![0.0; k.len() + 1];
    for (i, v) in k.iter().enumerate() {
        cum[i + 1] = cum[i] + v;
    }
    let mut gate = vec![0.0; n];
    for &(a, b) in &merged {
        let lo = a.saturating_sub(win);
        let hi = (b + win).min(n);
        for (i, g) in gate.iter_mut().enumerate().take(hi).skip(lo) {
            // out[i] = sum over m in [a, b) of k[i - m + win]; j = i - m + win in (i - b + win, i - a + win]
            let jlo = (i as i64 - b as i64 + win as i64 + 1).clamp(0, k.len() as i64) as usize;
            let jhi = (i as i64 - a as i64 + win as i64 + 1).clamp(0, k.len() as i64) as usize;
            *g += cum[jhi] - cum[jlo];
        }
    }
    gate.iter_mut().for_each(|g| *g = g.clamp(0.0, 1.0));
    gate
}

/// music_mix.py's master limiter. True when it had to act.
fn limit(l: &mut [f64], r: &mut [f64], ceiling: f64, lookahead: f64, release: f64) -> bool {
    let n = l.len();
    let peak = dsp::true_peak(l, r);
    if peak.iter().fold(0.0f64, |a, &b| a.max(b)) <= ceiling {
        return false;
    }
    let look = (lookahead.max(0.0) * SRF) as usize;
    let size = 2 * look + 1;
    let req: Vec<f64> = dsp::running_max(&peak, size).iter().map(|&p| (ceiling / p.max(1e-12)).min(1.0)).collect();
    // Hann-smoothed attack across the lookahead (only where some gain reduction is near)
    let kern = dsp::hann_kernel(size);
    let near = dsp::running_max(&req.iter().map(|v| 1.0 - v).collect::<Vec<_>>(), size);
    let mut smooth = vec![0.0; n];
    for i in 0..n {
        let (lo, hi) = (i.saturating_sub(look), (i + look).min(n - 1));
        let mut acc = 0.0;
        if near[i] > 0.0 {
            for (j, v) in req[lo..=hi].iter().enumerate() {
                acc += v * kern[lo + j + look - i];
            }
        } else {
            // all ones in reach: the kernel's sum over the in-range part (zero padding at the ends)
            for j in lo..=hi {
                acc += kern[j + look - i];
            }
        }
        smooth[i] = acc.min(ceiling / peak[i].max(1e-12));
    }
    let hop = 24;
    let n_l = n.div_ceil(hop);
    let rel = (-(hop as f64) / (release.max(1e-4) * SRF)).exp();
    let mut env = vec![1.0; n_l];
    let mut cur = 1.0f64;
    for (k, e) in env.iter_mut().enumerate() {
        let r_ = smooth[k * hop..((k + 1) * hop).min(n)].iter().fold(1.0f64, |a, &b| a.min(b));
        cur = if r_ < cur { r_ } else { rel * cur + (1.0 - rel) * r_ };
        *e = cur;
    }
    for i in 0..n {
        let k = i / hop;
        let g = if k + 1 >= n_l {
            env[n_l - 1]
        } else {
            let f = (i % hop) as f64 / hop as f64;
            env[k] * (1.0 - f) + env[k + 1] * f
        };
        let g = g.min(smooth[i]);
        l[i] *= g;
        r[i] *= g;
    }
    true
}

/// sfx_mix.py's master limiter: sample peaks, their running max over
/// `lookahead` (scipy maximum_filter1d: the window reaches half before, half
/// after), then a one-pole gain per sample toward ceiling / max. True when it had to act.
fn limit_sample_peak(l: &mut [f64], r: &mut [f64], ceiling: f64, lookahead: f64, attack: f64, release: f64) -> bool {
    let peak: Vec<f64> = l.iter().zip(r.iter()).map(|(a, b)| a.abs().max(b.abs())).collect();
    if peak.iter().fold(0.0f64, |a, &b| a.max(b)) <= ceiling {
        return false;
    }
    let size = ((lookahead * SRF) as usize).max(1);
    let over = dsp::running_max_window(&peak, size / 2, size - 1 - size / 2);
    let (att, rel) = ((-1.0 / (attack.max(1e-6) * SRF)).exp(), (-1.0 / (release.max(1e-6) * SRF)).exp());
    let mut cur = 1.0f64;
    for i in 0..l.len() {
        let target = 1.0 / (over[i] / ceiling).max(1.0);
        cur = if target < cur { att * cur + (1.0 - att) * target } else { rel * cur + (1.0 - rel) * target };
        l[i] *= cur;
        r[i] *= cur;
    }
    true
}

/// Write interleaved stereo f32 as a 32-bit float WAV.
pub fn write_wav(path: &Path, samples: &[f32]) -> Result<()> {
    use std::io::Write;
    let mut f = std::io::BufWriter::new(std::fs::File::create(path).with_context(|| format!("writing {}", path.display()))?);
    let data = (samples.len() * 4) as u32;
    f.write_all(b"RIFF")?;
    f.write_all(&(36 + data).to_le_bytes())?;
    f.write_all(b"WAVEfmt ")?;
    f.write_all(&16u32.to_le_bytes())?;
    f.write_all(&3u16.to_le_bytes())?; // IEEE float
    f.write_all(&2u16.to_le_bytes())?;
    f.write_all(&SR.to_le_bytes())?;
    f.write_all(&(SR * 8).to_le_bytes())?;
    f.write_all(&8u16.to_le_bytes())?;
    f.write_all(&32u16.to_le_bytes())?;
    f.write_all(b"data")?;
    f.write_all(&data.to_le_bytes())?;
    for s in samples {
        f.write_all(&s.to_le_bytes())?;
    }
    f.flush()?;
    Ok(())
}

/// Problems with the scene's audio fields, for `cutout check`.
pub fn check(scene: &Scene, root: &Path) -> (Vec<String>, Vec<String>) {
    let (mut errs, mut warns) = (vec![], vec![]);
    let exists = |p: &str| {
        let pb = PathBuf::from(p);
        if pb.is_absolute() {
            pb.is_file()
        } else {
            root.join(pb).is_file()
        }
    };
    for s in &scene.sounds {
        if !exists(&s.path) {
            errs.push(format!("sound at {:.2}s: missing {}", s.t, s.path));
        }
        if s.t < 0.0 || s.t > scene.duration {
            warns.push(format!("sound {} at {:.2}s is outside 0..{:.2}s", s.path, s.t, scene.duration));
        }
        if s.length.is_some_and(|l| l <= 0.0) || s.fade_in < 0.0 || s.fade_out < 0.0 {
            errs.push(format!("sound {} at {:.2}s: length and fades must be positive", s.path, s.t));
        }
    }
    if let Some(m) = &scene.music {
        if !exists(&m.path) {
            errs.push(format!("music: missing {}", m.path));
        }
        if !(0.25..=4.0).contains(&m.speed) {
            errs.push(format!("music: speed {} is outside 0.25..4", m.speed));
        }
        if let Some(d) = &m.duck {
            for sp in &d.spans {
                if sp[1] <= sp[0] {
                    warns.push(format!("music duck span [{:.2}, {:.2}] is empty", sp[0], sp[1]));
                }
            }
            for b in &d.pocket {
                if b[0] <= 0.0 || b[0] >= SR as f32 / 2.0 || b[2] <= 0.0 {
                    errs.push(format!("music pocket band {b:?}: need 0 < hz < 24000 and q > 0"));
                }
            }
        }
    }
    if let Some(v) = &scene.vo {
        if v.normalize.as_ref().is_some_and(|n| n.rms_db.is_some() && n.lufs.is_some()) {
            warns.push("vo.normalize has both rms_db and lufs; lufs wins".into());
        }
        if let Some(ln) = v.normalize.as_ref().and_then(|n| n.loudnorm.as_ref()) {
            // ffmpeg's own option ranges
            if !(-70.0..=-5.0).contains(&ln.i) || !(-9.0..=0.0).contains(&ln.tp) || !(1.0..=50.0).contains(&ln.lra) {
                errs.push(format!("vo.normalize.loudnorm: need I in -70..-5, TP in -9..0, LRA in 1..50 (got {}, {}, {})", ln.i, ln.tp, ln.lra));
            }
        }
        if scene.audio.is_none() && !scene.layers.iter().any(|l| l.audio.is_some() || matches!(&l.kind, LayerKind::Audio(a) if a.bus == Bus::Vo)) {
            warns.push("vo is set but there's no voice: no scene audio and no layer audio".into());
        }
    }
    if let Some(b) = &scene.bed {
        if !exists(&b.path) {
            errs.push(format!("bed: missing {}", b.path));
        }
    }
    if let Some(l) = scene.master.as_ref().and_then(|m| m.limiter.as_ref()) {
        if l.lookahead_ms < 0.0 || l.attack_ms <= 0.0 || l.release_ms <= 0.0 {
            errs.push("master.limiter: lookahead_ms must be >= 0, attack_ms and release_ms > 0".into());
        }
    }
    for l in &scene.layers {
        if let LayerKind::Audio(a) = &l.kind {
            // a missing file is reported by `Assets::missing`
            if !(a.speed > 0.0) {
                errs.push(format!("{}: speed must be above 0 (got {})", l.id, a.speed));
            }
            for (k, c) in a.clips.iter().enumerate() {
                if c.e <= c.s {
                    errs.push(format!("{}: clip {} ends ({:.3}) before it starts ({:.3})", l.id, k + 1, c.e, c.s));
                }
            }
            let (fi, fo) = a.cut_fade.fades();
            if a.fade_in < 0.0 || a.fade_out < 0.0 || fi < 0.0 || fo < 0.0 {
                errs.push(format!("{}: fades must be positive", l.id));
            }
            if a.bus == Bus::Music && scene.music.as_ref().map_or(true, |m| m.duck.is_none()) {
                warns.push(format!("{}: on the music bus with no music duck, it plays at its own level", l.id));
            }
        }
        if let Some(k) = &l.link {
            if scene.layers.iter().filter(|o| o.link.as_ref() == Some(k)).count() < 2 {
                warns.push(format!("{}: link \"{k}\" has no other clip", l.id));
            }
        }
        if l.audio.is_some() && !matches!(&l.kind, LayerKind::Baked(b) if !root.join(&b.path).is_dir() && !Path::new(&b.path).is_dir()) {
            warns.push(format!("{}: audio only plays from video-file layers", l.id));
        }
    }
    (errs, warns)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gate_is_smooth_and_full_inside() {
        let g = speech_gate(&[[1.0, 2.0]], 3 * SR as usize);
        assert!(g[(1.5 * SRF) as usize] > 0.999);
        assert!(g[(0.5 * SRF) as usize] < 1e-9);
        let e = (1.0 * SRF) as usize;
        assert!((g[e] - 0.5).abs() < 0.01, "{}", g[e]);
    }
    #[test]
    fn scene_fields_round_trip() {
        let s: Scene = serde_json::from_str(r#"{"duration": 2, "layers": [],
            "sounds": [{"path": "a.wav", "t": 0.5, "gain_db": -20, "align_peak": true}],
            "music": {"path": "m.mp3", "offset": 1.25, "gain_db": [{"t": 0, "v": 0}, {"t": 1, "v": 2}], "duck": {"snr_db": 12.4}},
            "master": {}}"#)
        .unwrap();
        assert!(uses_mix(&s));
        assert_eq!(s.sounds[0].fade_in, 0.02);
        assert_eq!(s.music.as_ref().unwrap().fade_out, 1.65);
        let back: Scene = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.sounds, s.sounds);
        assert_eq!(back.music, s.music);
        let plain: Scene = serde_json::from_str(r#"{"duration": 2, "layers": [], "audio": {"path": "a.mp3"}}"#).unwrap();
        assert!(!uses_mix(&plain));
        assert!(!serde_json::to_string(&plain).unwrap().contains("sounds"));
    }
    #[test]
    fn new_audio_fields_round_trip_and_old_scenes_keep_their_json() {
        let s: Scene = serde_json::from_str(r#"{"duration": 2, "layers": [{"id": "v", "type": "baked", "path": "x.mp4", "audio": {"fade_in": 0.01, "fade_out": 0.012}}],
            "music": {"path": "m.mp3", "duck": {"key": "vo", "bandpass": false, "threshold_db": -42}},
            "vo": {"normalize": {"rms_db": -18, "loudnorm": {"I": -14, "TP": -1.5, "LRA": 7, "sfx": true}}},
            "master": {"limiter_db": -1.8, "limiter": {"mode": "sample_peak"}}}"#)
        .unwrap();
        let d = s.music.as_ref().unwrap().duck.as_ref().unwrap();
        assert_eq!((d.key, d.bandpass, d.threshold_db, d.range_db), (DuckKey::Vo, false, -42.0, 18.0));
        let ln = s.vo.as_ref().unwrap().normalize.as_ref().unwrap().loudnorm.clone().unwrap();
        assert_eq!((ln.i, ln.tp, ln.lra, ln.sfx), (-14.0, -1.5, 7.0, true));
        let lim = s.master.as_ref().unwrap().limiter.clone().unwrap();
        assert_eq!((lim.mode, lim.ceiling_db, lim.lookahead_ms, lim.attack_ms, lim.release_ms), (LimiterMode::SamplePeak, None, 2.0, 1.0, 80.0));
        assert_eq!(s.layers[0].audio.as_ref().unwrap().fades(), (0.01, 0.012));
        let back: Scene = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!((back.music, back.vo, back.master), (s.music, s.vo, s.master));
        // scenes without the new fields write none of them
        let old: Scene = serde_json::from_str(r#"{"duration": 2, "layers": [], "music": {"path": "m.mp3", "duck": {}}, "vo": {"normalize": {"lufs": -14}}, "master": {}}"#).unwrap();
        let j = serde_json::to_string(&old).unwrap();
        for k in ["\"key\"", "bandpass", "threshold_db", "range_db", "loudnorm", "\"limiter\""] {
            assert!(!j.contains(k), "{k} in {j}");
        }
    }
    #[test]
    fn sample_peak_limiter_follows_sfx_mix() {
        // a 0 dBFS click on silence: the gain dips toward ceiling/peak with a 1 ms attack, comes back over 80 ms
        let n = 48000;
        let mut l = vec![0.1; n];
        l[2400] = 1.0;
        let mut r = l.clone();
        let ceiling = undb(-1.8);
        assert!(limit_sample_peak(&mut l, &mut r, ceiling, 0.002, 0.001, 0.080));
        // the gain is the same on both sides, and only moves within reach of the click
        assert!((l[2400] - r[2400]).abs() < 1e-12 && (l[100] - 0.1).abs() < 1e-12);
        let g_at = l[2400];
        // 48 samples of 1 ms attack: 1 - (1 - c/p)(1 - e^-1) roughly
        let want = 1.0 - (1.0 - ceiling) * (1.0 - (-48.0f64 / 48.0).exp());
        assert!((g_at - want).abs() < 0.01, "{g_at} vs {want}");
        assert!(l[2400 + 48] / 0.1 < 1.0 && l[n - 1] / 0.1 > 0.99);
    }
    /// Clip audio follows the picture: clip list, speed and in/out.
    #[test]
    fn clip_audio_follows_clips_and_speed() {
        // a source whose sample value is 0.001 * its own time in seconds
        let secs = 10.0;
        let src: Vec<f32> = (0..(secs * SRF) as usize).flat_map(|i| [(i as f64 / SRF * 0.001) as f32; 2]).collect();
        let cache = Cache::new();
        cache.map.lock().unwrap().insert("file:/nonexistent/ramp.wav".into(), Arc::new(src));
        let s: Scene = serde_json::from_str(
            r#"{"duration": 4, "layers": [{"id": "v", "type": "baked", "path": "/nonexistent/ramp.wav", "fps": 30,
                "in": 1, "out": 2.2, "speed": 2, "clips": [[2, 3], [5, 6]], "audio": {"fade": 0}}]}"#,
        )
        .unwrap();
        let m = mix(&s, Path::new("/"), &cache).unwrap();
        let at = |t: f64| m.samples[(t * SRF) as usize * 2] as f64 / 0.001;
        // before in, and after the clip list runs out (local 2.0 s at t = 2.0)
        assert!(at(0.5).abs() < 1e-6 && at(2.1).abs() < 1e-6, "{} {}", at(0.5), at(2.1));
        // t = 1.25: local 0.5 -> clip 1 at 2.5 s; t = 1.75: local 1.5 -> clip 2 at 5.5 s
        assert!((at(1.25) - 2.5).abs() < 1e-3, "{}", at(1.25));
        assert!((at(1.75) - 5.5).abs() < 1e-3, "{}", at(1.75));
        // speed 2: 0.1 s of scene is 0.2 s of source
        assert!((at(1.35) - at(1.25) - 0.2).abs() < 1e-3);
    }

    fn ramp_cache() -> Cache {
        let secs = 10.0;
        let src: Vec<f32> = (0..(secs * SRF) as usize).flat_map(|i| [(i as f64 / SRF * 0.001) as f32; 2]).collect();
        let cache = Cache::new();
        cache.map.lock().unwrap().insert("file:/nonexistent/ramp.wav".into(), Arc::new(src));
        // no ffprobe for the fake file: its timestamps don't jump
        cache.pts.lock().unwrap().insert(PathBuf::from("/nonexistent/ramp.wav"), None);
        cache
    }

    /// A detached audio layer mixes exactly as the video's own audio did.
    #[test]
    fn detached_audio_is_sample_identical() {
        let cache = ramp_cache();
        let mut s: Scene = serde_json::from_str(
            r#"{"duration": 4, "vo": {}, "sounds": [], "layers": [{"id": "v", "type": "baked", "path": "/nonexistent/ramp.wav", "fps": 30,
                "in": 0.5, "out": 3.2, "speed": 1.0, "start": 0.25, "clips": [[2, 3], [5, 6.5]], "audio": {"gain_db": -2, "fade_in": 0.01}}]}"#,
        )
        .unwrap();
        let before = mix(&s, Path::new("/"), &cache).unwrap().samples;
        crate::link::detach_audio(&mut s, Path::new("/"), 0).unwrap();
        assert!(matches!(s.layers[1].kind, LayerKind::Audio(_)));
        let after = mix(&s, Path::new("/"), &cache).unwrap().samples;
        assert!(before.iter().any(|v| v.abs() > 1e-4));
        assert_eq!(before, after);
        // the video alone is muted now; the audio layer alone carries it
        s.layers[1].hidden = true;
        let silent = mix(&s, Path::new("/"), &cache).unwrap().samples;
        assert!(silent.iter().all(|v| v.abs() < 1e-9));
    }

    #[test]
    fn audio_layer_gain_fades_and_buses() {
        let cache = ramp_cache();
        let s: Scene = serde_json::from_str(
            r#"{"duration": 4, "layers": [{"id": "a", "type": "audio", "path": "/nonexistent/ramp.wav", "bus": "sfx", "in": 1, "out": 3, "start": 2,
                "gain_db": [{"t": 1, "v": 0}, {"t": 3, "v": -20}], "fade_in": 0.5, "cut_fade": 0}]}"#,
        )
        .unwrap();
        assert!(uses_mix(&s));
        let m = mix(&s, Path::new("/"), &cache).unwrap();
        let at = |t: f64| m.samples[(t * SRF) as usize * 2] as f64 / 0.001;
        assert!(at(0.9).abs() < 1e-6 && at(3.1).abs() < 1e-6);
        // t = 1.25: source 2.25, half way up the fade, gain -2.5 dB
        assert!((at(1.25) - 2.25 * 0.5 * undb(-2.5)).abs() < 2e-3, "{}", at(1.25));
        // t = 2: source 3, -10 dB
        assert!((at(2.0) - 3.0 * undb(-10.0)).abs() < 2e-3, "{}", at(2.0));
        // round trip keeps the fields; defaults stay off the page
        let j = serde_json::to_string(&s.layers[0]).unwrap();
        assert!(j.contains("\"bus\":\"sfx\"") && j.contains("\"cut_fade\":0.0") && !j.contains("speed"), "{j}");
        let back: crate::scene::Layer = serde_json::from_str(&j).unwrap();
        assert_eq!(serde_json::to_value(&back).unwrap(), serde_json::to_value(&s.layers[0]).unwrap());
        // the music bus without a bed plays at its own level; with "vo" it goes through vo processing
        let mut s2 = s.clone();
        if let LayerKind::Audio(a) = &mut s2.layers[0].kind {
            a.bus = Bus::Music;
        }
        let m2 = mix(&s2, Path::new("/"), &cache).unwrap();
        assert_eq!(m.samples, m2.samples);
    }
}
