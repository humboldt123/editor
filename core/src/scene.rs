//! The scene file: versioned JSON. Paths inside are relative to the repo root
//! (the folder holding assets/ and scripts/), so the same file works on the Mac
//! and in a cloud checkout.

use crate::anim::{Track, Vec2};
pub use crate::shape::{Blend, Fill, Glow, Gradient, ShapeSpec};
pub use crate::media::{Clip, CompSpec, Edge};
use std::sync::Arc;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// v2: a group's children are placed in the group's px (from its top-left);
/// v1 measured them from its anchor point (still read that way).
pub const FORMAT_VERSION: u32 = 2;

pub type Rgba = [u8; 4];
pub type Rgb = [u8; 3];

/// A color in JSON: [r, g, b], [r, g, b, a] (numbers, rounded and clamped) or
/// "#rrggbb[aa]", so a component's color param (always 4 channels) fits
/// wherever a color goes.
pub fn color_from(v: &serde_json::Value) -> Option<Rgba> {
    match v {
        serde_json::Value::String(s) => crate::parts::parse_color(s),
        serde_json::Value::Array(a) if a.len() == 3 || a.len() == 4 => {
            let c: Vec<u8> = a.iter().map(|x| x.as_f64().map(|f| f.round().clamp(0.0, 255.0) as u8)).collect::<Option<_>>()?;
            Some([c[0], c[1], c[2], c.get(3).copied().unwrap_or(255)])
        }
        _ => None,
    }
}
fn color_err<E: serde::de::Error>(v: &serde_json::Value) -> E {
    E::custom(format!("{v} is not a color ([r, g, b], [r, g, b, a] or \"#rrggbb\")"))
}
pub fn de_rgba<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Rgba, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    color_from(&v).ok_or_else(|| color_err(&v))
}
pub fn de_rgb<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Rgb, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    color_from(&v).map(|c| [c[0], c[1], c[2]]).ok_or_else(|| color_err(&v))
}
pub fn de_opt_rgba<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Rgba>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    if v.is_null() {
        return Ok(None);
    }
    color_from(&v).map(Some).ok_or_else(|| color_err(&v))
}

/// A number in JSON, or an expression evaluated once when the scene loads
/// (in a component, after its params are put in: `"p.rough * 2"`).
pub fn de_num<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
    use serde::de::Error;
    match serde_json::Value::deserialize(d)? {
        serde_json::Value::Number(n) => Ok(n.as_f64().unwrap_or(0.0) as f32),
        serde_json::Value::Bool(b) => Ok(if b { 1.0 } else { 0.0 }),
        serde_json::Value::String(s) => {
            let e = crate::expr::Expr::parse(&s).map_err(|e| D::Error::custom(format!("\"{s}\": {e}")))?;
            let v = e.eval(&crate::expr::vars_at(0.0));
            if v.is_finite() {
                Ok(v as f32)
            } else {
                Err(D::Error::custom(format!("\"{s}\" isn't a number here")))
            }
        }
        v => Err(D::Error::custom(format!("{v} is not a number"))),
    }
}

/// A canvas side: whole px, or (in a component) an expression of its params.
fn de_px<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    if let Some(n) = v.as_u64().and_then(|n| u32::try_from(n).ok()) {
        return Ok(n);
    }
    if !v.is_string() {
        return Err(serde::de::Error::custom(format!("{v} is not a size in whole px")));
    }
    de_num(v).map(|n| n.clamp(1.0, 16384.0) as u32).map_err(serde::de::Error::custom)
}

fn d_version() -> u32 {
    FORMAT_VERSION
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
fn d_one() -> f32 {
    1.0
}
fn d_bg() -> Rgba {
    [0, 0, 0, 255]
}
pub(crate) fn is_false(b: &bool) -> bool {
    !*b
}
fn is_zero(v: &f32) -> bool {
    *v == 0.0
}
fn is_one(v: &f32) -> bool {
    *v == 1.0
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Scene {
    #[serde(default = "d_version")]
    pub version: u32,
    #[serde(default = "d_w", deserialize_with = "de_px")]
    pub width: u32,
    #[serde(default = "d_h", deserialize_with = "de_px")]
    pub height: u32,
    #[serde(default = "d_fps")]
    pub fps: f32,
    pub duration: f32,
    /// The scene is as long as its clips: `duration` follows the last one (see `cut::settle`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub fit_length: bool,
    #[serde(default = "d_bg", deserialize_with = "crate::scene::de_rgba")]
    pub background: Rgba,
    #[serde(default)]
    pub camera: Camera,
    #[serde(default)]
    pub effects: Effects,
    /// Music or a voice take to play and show as a waveform in the editor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<AudioRef>,
    /// Caption words (takes/<slug>/words.json) shown on the timeline for snapping.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<WordsRef>,
    /// Sound effects at scene times (see `mix`). Any of sounds/music/vo/master/bed
    /// (or a layer `audio`) switches `cutout render` to the full mix.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sounds: Vec<crate::mix::Sound>,
    /// Music bed: offset, tape speed, ducking under the voice, swell, fades.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub music: Option<crate::mix::Music>,
    /// Voice bus processing for `audio` and layer audio: high-pass and level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vo: Option<crate::mix::VoBus>,
    /// Limiter ceiling and AAC bitrate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master: Option<crate::mix::Master>,
    /// Room tone under everything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bed: Option<crate::mix::Bed>,
    /// Beat markers set by hand (scene times, in order): the timeline snaps to them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<f32>,
    /// Free-form notes: where the scene came from, credits for the post caption.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    /// Bottom to top.
    pub layers: Vec<Layer>,
    /// Effects on the finished frame (before grain and vignette): the same
    /// stack a layer takes, e.g. a beat-hit zoom blur keyed on over a few frames.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub post: Vec<crate::fx::Effect>,
    /// Component parameters: a scene with these is a template other scenes
    /// use as a comp layer with `params` (see `component`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<crate::parts::Param>,
    /// The file as written, placeholders and all (components only).
    #[serde(skip)]
    pub template: Option<Arc<serde_json::Value>>,
    /// Fields this build doesn't know, kept as written.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AudioRef {
    pub path: String,
    /// Seconds into the audio file that line up with scene time 0.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub offset: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WordsRef {
    pub path: String,
    /// Seconds into the take that line up with scene time 0.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub offset: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Camera {
    /// 1 = whole canvas; 1.04 = 4% push-in.
    pub zoom: Track<f32>,
    /// Point the camera zooms toward, canvas px.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<Track<Vec2>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shake: Vec<Shake>,
}
impl Default for Camera {
    fn default() -> Self {
        Camera { zoom: Track::constant(1.0), focus: None, shake: vec![] }
    }
}

/// kit.py `shake()`: a decaying jitter starting at `t`.
/// `mode: "random"` jumps to a new offset each frame instead, as
/// `rr = np.random.default_rng(int(t*fps) + seed); (rr.uniform(-a, a), rr.uniform(-a, a))`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Shake {
    pub t: f32,
    pub amp: f32,
    #[serde(default = "d_shake_dur")]
    pub dur: f32,
    #[serde(default, skip_serializing_if = "ShakeMode::is_sine")]
    pub mode: ShakeMode,
    /// Random mode: added to the frame number before seeding.
    #[serde(default, skip_serializing_if = "is_zero_u")]
    pub seed: u32,
    /// Random mode: frames per second of the jitter (default: the scene's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<f32>,
    /// Fade the amplitude to 0 over `dur` (the sine mode always does).
    #[serde(default = "d_true", skip_serializing_if = "is_true")]
    pub decay: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ShakeMode {
    #[default]
    Sine,
    Random,
}
impl ShakeMode {
    pub fn is_sine(&self) -> bool {
        *self == ShakeMode::Sine
    }
}
fn is_zero_u(v: &u32) -> bool {
    *v == 0
}
fn d_true() -> bool {
    true
}
fn is_true(b: &bool) -> bool {
    *b
}
fn d_shake_dur() -> f32 {
    0.3
}
impl Shake {
    /// The kit's decaying sine shake.
    pub fn kick(t: f32, amp: f32, dur: f32) -> Shake {
        Shake { t, amp, dur, mode: ShakeMode::Sine, seed: 0, fps: None, decay: true }
    }
    pub fn offset(&self, t: f32) -> Vec2 {
        if t >= self.t && t < self.t + self.dur {
            let k = 1.0 - (t - self.t) / self.dur;
            match self.mode {
                ShakeMode::Sine => [(t * 90.0).sin() * self.amp * k, (t * 77.0).cos() * self.amp * k],
                ShakeMode::Random => {
                    let a = if self.decay { self.amp * k } else { self.amp };
                    let fps = self.fps.unwrap_or_else(|| crate::expr::scope().fps).max(1e-3);
                    let frame = ((t * fps + 1e-4).floor().max(0.0) as u64) + self.seed as u64;
                    let u = crate::expr::np_uniforms(frame, 2);
                    [(-a as f64 + 2.0 * a as f64 * u[0]) as f32, (-a as f64 + 2.0 * a as f64 * u[1]) as f32]
                }
            }
        } else {
            [0.0, 0.0]
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Effects {
    /// Film grain strength (kit.py fin() uses 0.25).
    #[serde(default)]
    pub grain: f32,
    /// How often the grain pattern changes.
    #[serde(default = "d_grain_fps")]
    pub grain_fps: f32,
    /// Darken toward the corners: rgb *= 1 - v*(0.6 x^2 + 0.5 y^2).
    #[serde(default)]
    pub vignette: f32,
}
fn d_grain_fps() -> f32 {
    12.0
}
impl Default for Effects {
    fn default() -> Self {
        Effects { grain: 0.0, grain_fps: 12.0, vignette: 0.0 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct Layer {
    pub id: String,
    #[serde(flatten)]
    pub kind: LayerKind,
    #[serde(default)]
    pub transform: Transform,
    /// Visible from `in` (inclusive) to `out` (exclusive), scene seconds.
    #[serde(rename = "in", default, skip_serializing_if = "is_zero")]
    pub t_in: f32,
    #[serde(rename = "out", default, skip_serializing_if = "Option::is_none")]
    pub t_out: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sticker: Option<Sticker>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow: Option<Shadow>,
    /// Color applied at draw time, so it can be keyed (flash red, drain to grey).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grade: Option<Grade>,
    /// How the layer mixes with what's under it.
    #[serde(default, skip_serializing_if = "Blend::is_normal")]
    pub blend: Blend,
    /// Colored halo of the layer's blurred alpha, drawn behind it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glow: Option<Glow>,
    /// Sine wobble added on top of the keyframes (the kit's idle bob and sway).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wobble: Vec<Wobble>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shake: Vec<Shake>,
    /// Focal length in px for `transform.yaw`/`pitch` (kit.py card_quad f=2200).
    #[serde(default = "d_focal", skip_serializing_if = "is_focal")]
    pub perspective: f32,
    /// How much a yawed layer darkens edge-on: rgb *= 1 - edge_shade * |sin yaw|.
    #[serde(default = "d_edge_shade", skip_serializing_if = "is_edge_shade")]
    pub edge_shade: f32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub hidden: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub locked: bool,
    /// Timeline track (higher draws on top). Clips that don't overlap in time
    /// can share a track. Missing: the layer's index in `layers`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track: Option<u32>,
    /// Name of the folder this clip's track sits in on the timeline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Play this video layer's own sound (into the voice bus) from in to out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<crate::mix::LayerAudio>,
    /// Effect stack run on the layer's pixels, in order (see `fx`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<crate::fx::Effect>,
    /// Shapes that cut the layer (one object or a list).
    #[serde(default, skip_serializing_if = "crate::fx::Masks::is_empty")]
    pub mask: crate::fx::Masks,
    /// Show the layer only where another layer is (track matte).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matte: Option<crate::fx::Matte>,
    /// Draw the layer as several copies (brick walls, confetti, star fields).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<crate::fx::Repeat>,
    /// `nearest` for crisp scaled pixel art.
    #[serde(default, skip_serializing_if = "crate::fx::Sampling::is_linear")]
    pub sampling: crate::fx::Sampling,
    /// Id of a layer whose transform this one rides on: position is then
    /// relative to the parent's anchor point, turned and scaled with it, and
    /// opacity multiplies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Apply `grade` to the picture before the sticker outline, so the white edge stays white.
    #[serde(default, skip_serializing_if = "is_false")]
    pub grade_before_sticker: bool,
    /// Travel along a path (motes, comets): replaces the position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow: Option<crate::fx::Follow>,
    /// Clips sharing a link id move, trim and split together on the timeline
    /// (a video and its detached audio, see `link`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// Fields this build doesn't know (notes, tool metadata), kept as written.
    #[serde(flatten, skip_serializing)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// Layer fields at the top level (not the kind's).
const LAYER_FIELDS: &[&str] = &[
    "id", "transform", "in", "out", "sticker", "shadow", "grade", "blend", "glow", "wobble", "shake", "perspective", "edge_shade", "hidden", "locked", "track", "group", "audio", "effects", "mask", "matte", "repeat", "sampling",
    "parent", "grade_before_sticker", "follow", "link", "type",
];

impl<'de> Deserialize<'de> for Layer {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Layer, D::Error> {
        use serde::de::Error;
        let m = serde_json::Map::<String, serde_json::Value>::deserialize(d)?;
        let mut l = Layer::deserialize(serde_json::Value::Object(m.clone())).map_err(D::Error::custom)?;
        // the catch-all also sees the kind's fields: keep only keys the kind ignores
        if l.extra.keys().any(|k| !LAYER_FIELDS.contains(&k.as_str())) {
            let full = serde_json::to_value(&l.kind).ok();
            let known: Vec<String> = l
                .extra
                .keys()
                .filter(|k| !LAYER_FIELDS.contains(&k.as_str()))
                .filter(|k| {
                    let mut m2 = m.clone();
                    m2.remove(*k);
                    serde_json::from_value::<LayerKind>(serde_json::Value::Object(m2)).ok().and_then(|k2| serde_json::to_value(&k2).ok()) != full
                })
                .cloned()
                .collect();
            l.extra.retain(|k, _| !LAYER_FIELDS.contains(&k.as_str()) && !known.contains(k));
        } else {
            l.extra.clear();
        }
        Ok(l)
    }
}

impl Serialize for Layer {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        struct Core<'a>(&'a Layer);
        impl Serialize for Core<'_> {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                Layer::serialize(self.0, s)
            }
        }
        #[derive(Serialize)]
        struct Out<'a> {
            #[serde(flatten)]
            core: Core<'a>,
            #[serde(flatten)]
            extra: serde_json::Map<String, serde_json::Value>,
        }
        let mut extra = self.extra.clone();
        if !extra.is_empty() {
            // never write a key twice: what the layer writes itself wins
            if let Ok(serde_json::Value::Object(core)) = Layer::serialize(self, serde_json::value::Serializer) {
                extra.retain(|k, _| !core.contains_key(k));
            }
        }
        Out { core: Core(self), extra }.serialize(s)
    }
}

impl Layer {
    pub fn end(&self, duration: f32) -> f32 {
        self.t_out.unwrap_or(duration)
    }
    pub fn visible_at(&self, t: f32) -> bool {
        !self.hidden && t >= self.t_in && self.t_out.map_or(true, |o| t < o)
    }
    pub fn type_name(&self) -> &'static str {
        match &self.kind {
            LayerKind::Image(_) => "image",
            LayerKind::Solid(_) => "solid",
            LayerKind::Text(_) => "text",
            LayerKind::Baked(_) => "baked",
            LayerKind::Shape(_) => "shape",
            LayerKind::Captions(_) => "captions",
            LayerKind::Comp(_) => "comp",
            LayerKind::Adjustment(_) => "adjustment",
            LayerKind::Group(_) => "group",
            LayerKind::Shader(_) => "shader",
            LayerKind::Audio(_) => "audio",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum LayerKind {
    Image(ImageSpec),
    Solid(SolidSpec),
    Text(TextSpec),
    Baked(BakedSpec),
    Shape(ShapeSpec),
    /// Word-by-word caption lines from a words file (see captions.rs).
    Captions(crate::captions::CaptionsSpec),
    /// Another scene, rendered into this layer each frame.
    Comp(CompSpec),
    /// Runs its effects over everything drawn below it.
    Adjustment(crate::fx::AdjustmentSpec),
    /// A handle other layers parent to; with `unit`, its children render
    /// together into one picture that takes this layer's sticker, shadow and effects.
    Group(crate::fx::GroupSpec),
    /// A picture drawn by custom WGSL (see `shader`).
    Shader(crate::shader::ShaderSpec),
    /// A sound clip: no picture, mixed into a bus (see `mix::AudioSpec`).
    Audio(crate::mix::AudioSpec),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ImageSpec {
    pub path: String,
    /// Source rectangle [x, y, w, h] in image px; the layer's size is this rect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<[f32; 4]>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub flip_x: bool,
    #[serde(default, skip_serializing_if = "Adjust::is_identity")]
    pub adjust: Adjust,
    /// Highlighter sweeps over line boxes, drawn into the texture.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marks: Vec<crate::marks::Mark>,
    /// Round the picture's corners (px), before the sticker and shadow.
    #[serde(default, skip_serializing_if = "is_zero", deserialize_with = "de_num")]
    pub radius: f32,
    /// Flipbook: a list of image files, or a glob like "walk_*.png" (sorted);
    /// `path` is then only the first frame (for the editor's thumbnail).
    #[serde(default, skip_serializing_if = "Frames::is_empty")]
    pub frames: Frames,
    /// Flipbook from a sprite sheet: `path` split into cells, row by row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<Sheet>,
    /// Which flipbook frame (keys or an expression; wraps around). Default:
    /// `frame_fps` frames per second from the layer's in time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<Track<f32>>,
    #[serde(default = "d_frame_fps", skip_serializing_if = "is_frame_fps")]
    pub frame_fps: f32,
    /// Repeat the picture to fill a box (tilemaps, floors, wallpaper).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tile: Option<Tile>,
}
fn d_frame_fps() -> f32 {
    12.0
}
fn is_frame_fps(v: &f32) -> bool {
    *v == 12.0
}

/// A list of files or one glob pattern.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(untagged)]
pub enum Frames {
    #[default]
    None,
    Glob(String),
    List(Vec<String>),
}
impl Frames {
    pub fn is_empty(&self) -> bool {
        match self {
            Frames::None => true,
            Frames::Glob(g) => g.is_empty(),
            Frames::List(l) => l.is_empty(),
        }
    }
}

/// `{"cols": 8, "rows": 2, "count": 14}`: cells of equal size, read row by row.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct Sheet {
    pub cols: u32,
    #[serde(default = "d_one_u")]
    pub rows: u32,
    /// Cells in use (default cols × rows).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
}
fn d_one_u() -> u32 {
    1
}

/// `{"size": [1080, 400], "repeat": "x", "offset": [0, 0], "scale": 1}`
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Tile {
    /// The layer's box, px.
    pub size: Vec2,
    #[serde(default)]
    pub repeat: TileRepeat,
    /// Where the first copy's corner sits (keyframe or expression it to scroll).
    #[serde(default = "d_zero2_track", skip_serializing_if = "is_zero2_track")]
    pub offset: Track<Vec2>,
    /// Size of one copy relative to the picture.
    #[serde(default = "d_one", skip_serializing_if = "is_one")]
    pub scale: f32,
}
fn d_zero2_track() -> Track<Vec2> {
    Track::constant([0.0, 0.0])
}
fn is_zero2_track(t: &Track<Vec2>) -> bool {
    t.is_const(&[0.0, 0.0])
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum TileRepeat {
    #[default]
    Both,
    X,
    Y,
}

impl ImageSpec {
    pub fn is_flipbook(&self) -> bool {
        !self.frames.is_empty() || self.sheet.is_some()
    }
    /// The flipbook frame index at t (unwrapped), for a layer starting at `t_in`.
    pub fn frame_index(&self, t: f32, t_in: f32) -> i64 {
        match &self.frame {
            Some(tr) => tr.eval(t).floor() as i64,
            None => ((t - t_in) * self.frame_fps + 1e-4).floor() as i64,
        }
    }
}

/// Static colour adjustments, baked into the texture once.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Adjust {
    #[serde(default = "d_one", skip_serializing_if = "is_one")]
    pub brightness: f32,
    #[serde(default = "d_one", skip_serializing_if = "is_one")]
    pub saturation: f32,
    /// Corner darkening over the layer's own area (backdrops.py uses 0.35).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub vignette: f32,
}
impl Default for Adjust {
    fn default() -> Self {
        Adjust { brightness: 1.0, saturation: 1.0, vignette: 0.0 }
    }
}
impl Adjust {
    pub fn is_identity(&self) -> bool {
        *self == Adjust::default()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SolidSpec {
    #[serde(deserialize_with = "crate::scene::de_rgba")]
    pub color: Rgba,
    pub size: Vec2,
    #[serde(default, skip_serializing_if = "is_zero", deserialize_with = "de_num")]
    pub radius: f32,
    /// A gradient (or flat color) that replaces `color`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<Fill>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TextSpec {
    /// Lines separated by \n. `{value}` is replaced by the `value` track.
    #[serde(default)]
    pub text: String,
    /// Per-line overrides; when present they replace `text`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<TextLine>,
    /// "serif" (Instrument Serif), "mono" (Latin Modern Mono), "sans" (the system's) or a path to a font.
    #[serde(default = "d_font")]
    pub font: String,
    /// px; keys or an expression grow it (re-rastered at each whole px).
    #[serde(default = "d_size")]
    pub size: Track<f32>,
    #[serde(default = "d_ink", deserialize_with = "crate::scene::de_rgba")]
    pub color: Rgba,
    #[serde(default = "d_lh")]
    pub line_height: f32,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "box")]
    pub bx: Option<TextBox>,
    /// A number counted up or down over time, written where `{value}` is (with thousands commas).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Track<f32>>,
    /// Greedy word wrap: the widest a line may get, in px (box padding not included).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrap: Option<f32>,
    /// Typewriter: how many characters show (line breaks count as one); the
    /// fractional part fades the next character in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reveal: Option<Track<f32>>,
    /// A block caret after the last shown character.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caret: Option<crate::textfx::Caret>,
    /// Highlighter marks swept behind character ranges.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marks: Vec<crate::textfx::Mark>,
    /// A speech-bubble wedge or thought dots from the box toward a point.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tail: Option<crate::textfx::Tail>,
    /// Typewriter: `fade` (each character fades in over one step) or `pop`
    /// (each appears whole, like `text[:int(n)]`).
    #[serde(default, skip_serializing_if = "crate::textfx::RevealMode::is_fade")]
    pub reveal_mode: crate::textfx::RevealMode,
    /// An outline around the glyphs (PIL `stroke_width` / `stroke_fill`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke: Option<crate::textfx::TextStroke>,
}
fn d_font() -> String {
    "serif".into()
}
fn d_size() -> Track<f32> {
    Track::constant(60.0)
}

impl TextSpec {
    /// The size at t: a moving size snaps to whole px (one texture per px,
    /// like PIL re-rendering each size); a fixed one is used as written.
    pub fn size_at(&self, t: f32) -> f32 {
        if self.size.has_expr() || self.size.is_animated() {
            let v = self.size.eval(t);
            if v.is_finite() { v.round().max(1.0) } else { 1.0 }
        } else {
            self.size.keys[0].v
        }
    }
    /// The spec with its size fixed at t (what a texture is built from and keyed by).
    pub fn resolved(&self, t: f32) -> TextSpec {
        let mut s = self.clone();
        if s.size.has_expr() || s.size.is_animated() {
            s.size = Track::constant(self.size_at(t));
        }
        s
    }
    /// The size of a resolved spec.
    pub fn size_px(&self) -> f32 {
        self.size.keys[0].v
    }
}
fn d_ink() -> Rgba {
    [24, 20, 16, 255]
}
fn d_lh() -> f32 {
    1.15
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TextLine {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::scene::de_opt_rgba")]
    pub color: Option<Rgba>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TextBox {
    #[serde(deserialize_with = "crate::scene::de_rgba")]
    pub fill: Rgba,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::scene::de_opt_rgba")]
    pub outline: Option<Rgba>,
    #[serde(default = "d_ow")]
    pub outline_width: f32,
    #[serde(default)]
    pub radius: f32,
    /// [x, y] padding around the text.
    #[serde(default = "d_pad")]
    pub pad: Vec2,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_size: Option<Vec2>,
    /// Ragged torn-paper top and bottom edges (the kit's number strips).
    #[serde(default, skip_serializing_if = "is_false")]
    pub torn: bool,
}
fn d_ow() -> f32 {
    3.0
}
fn d_pad() -> Vec2 {
    [24.0, 14.0]
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct BakedSpec {
    /// A folder of numbered PNGs (with alpha) or a video file, from a Python generator.
    pub path: String,
    /// Frame rate of the sequence.
    #[serde(default = "d_fps")]
    pub fps: f32,
    #[serde(default, skip_serializing_if = "is_false", rename = "loop")]
    pub looped: bool,
    /// Seconds into the sequence at the layer's `in` time.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub start: f32,
    /// The command that regenerates the frames (run from the repo root), for `cutout check`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generator: Option<String>,
    /// Playback rate: source time = start + (t - in) * speed.
    #[serde(default = "d_one", skip_serializing_if = "is_one")]
    pub speed: f32,
    /// Pieces of the source laid back to back (a cut take), source seconds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clips: Vec<Clip>,
    /// Keep the picture inside [lo, hi] source seconds (the voice is untouched).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<[f32; 2]>,
    /// What shows beyond the frame when a zoom or drop exposes the canvas.
    #[serde(default, skip_serializing_if = "Edge::is_transparent")]
    pub edge: Edge,
    /// Round the picture's corners (px), before the sticker and shadow.
    #[serde(default, skip_serializing_if = "is_zero", deserialize_with = "de_num")]
    pub radius: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(from = "TransformRepr")]
pub struct Transform {
    /// Canvas px of the anchor point.
    pub position: Track<Vec2>,
    /// Uniform scale. On disk `scale` may also be `[sx, sy]` (or keys of
    /// those): that loads as scale 1 and a `scale_xy` track.
    #[serde(default = "one_track")]
    pub scale: Track<f32>,
    /// Per-axis stretch, multiplied with `scale` (non-uniform scaling).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale_xy: Option<Track<Vec2>>,
    /// Degrees, clockwise.
    #[serde(default = "zero_track")]
    pub rotation: Track<f32>,
    /// The layer's pivot, as a fraction of its size (0.5, 0.5 = centre).
    #[serde(default = "centre_track")]
    pub anchor: Track<Vec2>,
    #[serde(default = "one_track")]
    pub opacity: Track<f32>,
    /// Draw order: higher is in front. Ties keep list order.
    #[serde(default = "zero_track")]
    pub z: Track<f32>,
    /// Degrees of 3D turn about the vertical axis through the anchor, seen
    /// in perspective (kit.py card_quad; see Layer::perspective).
    #[serde(default = "zero_track", skip_serializing_if = "is_zero_track")]
    pub yaw: Track<f32>,
    /// Degrees of 3D tilt about the horizontal axis through the anchor.
    #[serde(default = "zero_track", skip_serializing_if = "is_zero_track")]
    pub pitch: Track<f32>,
}
fn is_zero_track(t: &Track<f32>) -> bool {
    t.is_const(&0.0)
}
fn d_focal() -> f32 {
    2200.0
}
fn is_focal(v: &f32) -> bool {
    *v == 2200.0
}
fn d_edge_shade() -> f32 {
    0.3
}
fn is_edge_shade(v: &f32) -> bool {
    *v == 0.3
}
/// `scale` on disk: a number, or [sx, sy].
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(untagged)]
enum ScaleIn {
    Uniform(f32),
    Xy(Vec2),
}

impl crate::anim::TrackValue for ScaleIn {
    fn comp(&self, i: usize) -> f32 {
        match self {
            ScaleIn::Uniform(s) => *s,
            ScaleIn::Xy(v) => v[i.min(1)],
        }
    }
    fn set_comp(&mut self, i: usize, v: f32) {
        match self {
            ScaleIn::Uniform(s) => *s = v,
            ScaleIn::Xy(p) => p[i.min(1)] = v,
        }
    }
    fn from_comps(c: &[f32]) -> Self {
        match c {
            [x, y, ..] => ScaleIn::Xy([*x, *y]),
            _ => ScaleIn::Uniform(c.first().copied().unwrap_or(1.0)),
        }
    }
}

#[derive(Deserialize)]
struct TransformRepr {
    position: Track<Vec2>,
    #[serde(default = "one_scale_in")]
    scale: Track<ScaleIn>,
    #[serde(default)]
    scale_xy: Option<Track<Vec2>>,
    #[serde(default = "zero_track")]
    rotation: Track<f32>,
    #[serde(default = "centre_track")]
    anchor: Track<Vec2>,
    #[serde(default = "one_track")]
    opacity: Track<f32>,
    #[serde(default = "zero_track")]
    z: Track<f32>,
    #[serde(default = "zero_track")]
    yaw: Track<f32>,
    #[serde(default = "zero_track")]
    pitch: Track<f32>,
}
fn one_scale_in() -> Track<ScaleIn> {
    Track::constant(ScaleIn::Uniform(1.0))
}
impl From<TransformRepr> for Transform {
    fn from(r: TransformRepr) -> Self {
        // an expression per axis (["1 + 0.1*sin(t)", 1]) makes it a stretch
        let expr_xy = r.scale.expr.as_ref().map_or(false, |e| e.comps.len() > 1);
        let uniform = !expr_xy && r.scale.keys.iter().all(|k| matches!(k.v, ScaleIn::Uniform(_)));
        let key = |k: &crate::anim::Key<ScaleIn>| -> crate::anim::Key<Vec2> {
            let v = match k.v {
                ScaleIn::Uniform(s) => [s, s],
                ScaleIn::Xy(v) => v,
            };
            crate::anim::Key { t: k.t, v, ease: k.ease }
        };
        let (scale, scale_xy) = if uniform {
            let keys = r.scale.keys.iter().map(|k| crate::anim::Key { t: k.t, v: if let ScaleIn::Uniform(s) = k.v { s } else { 1.0 }, ease: k.ease }).collect();
            (Track { keys, expr: r.scale.expr.clone() }, r.scale_xy)
        } else {
            (one_track(), Some(Track { keys: r.scale.keys.iter().map(key).collect(), expr: r.scale.expr.clone() }))
        };
        Transform { position: r.position, scale, scale_xy, rotation: r.rotation, anchor: r.anchor, opacity: r.opacity, z: r.z, yaw: r.yaw, pitch: r.pitch }
    }
}

/// Per-layer color: brightness and contrast, saturation (0 = grey), and a mix
/// toward `tint_color` (0..1; subliminal's `tinted()`). All keyframeable.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Grade {
    #[serde(default = "one_track")]
    pub brightness: Track<f32>,
    #[serde(default = "one_track")]
    pub contrast: Track<f32>,
    #[serde(default = "one_track")]
    pub saturation: Track<f32>,
    #[serde(default = "zero_track")]
    pub tint: Track<f32>,
    #[serde(default = "tint_red", deserialize_with = "crate::scene::de_rgb")]
    pub tint_color: [u8; 3],
}
fn tint_red() -> [u8; 3] {
    [214, 40, 40]
}
impl Default for Grade {
    fn default() -> Self {
        Grade { brightness: one_track(), contrast: one_track(), saturation: one_track(), tint: zero_track(), tint_color: tint_red() }
    }
}
impl Grade {
    /// [brightness, contrast, saturation, tint, r, g, b] at t, or None when it changes nothing.
    pub fn at(&self, t: f32) -> Option<[f32; 7]> {
        let v = [self.brightness.eval(t), self.contrast.eval(t), self.saturation.eval(t), self.tint.eval(t).clamp(0.0, 1.0)];
        if (v[0] - 1.0).abs() < 1e-4 && (v[1] - 1.0).abs() < 1e-4 && (v[2] - 1.0).abs() < 1e-4 && v[3] < 1e-4 {
            return None;
        }
        let c = self.tint_color.map(|x| x as f32 / 255.0);
        Some([v[0], v[1], v[2], v[3], c[0], c[1], c[2]])
    }
}

/// Apply a grade to straight-alpha rgb in 0..1 (the GPU shader does the same).
pub fn grade_rgb(c: [f32; 3], g: &[f32; 7]) -> [f32; 3] {
    let mut c = c.map(|x| ((x * g[0]) - 0.5) * g[1] + 0.5);
    let l = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    for (i, x) in c.iter_mut().enumerate() {
        *x = l + (*x - l) * g[2];
        *x = (*x * (1.0 - g[3]) + g[4 + i] * g[3]).clamp(0.0, 1.0);
    }
    c
}

fn one_track() -> Track<f32> {
    Track::constant(1.0)
}
fn zero_track() -> Track<f32> {
    Track::constant(0.0)
}
fn centre_track() -> Track<Vec2> {
    Track::constant([0.5, 0.5])
}
impl Default for Transform {
    fn default() -> Self {
        Transform {
            position: Track::constant([540.0, 960.0]),
            scale: one_track(),
            scale_xy: None,
            rotation: zero_track(),
            anchor: centre_track(),
            opacity: one_track(),
            z: zero_track(),
            yaw: zero_track(),
            pitch: zero_track(),
        }
    }
}

/// The kit's rough white "sticker" outline, baked into the texture once.
/// A list `[inner, outer]` (or an `outer` field) draws a second outline
/// around the first.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Sticker {
    /// Outline width in the layer's own px.
    #[serde(default = "d_outline")]
    pub width: f32,
    #[serde(default = "d_rough")]
    pub rough: f32,
    #[serde(default = "d_paper", deserialize_with = "crate::scene::de_rgb")]
    pub color: Rgb,
    #[serde(default)]
    pub seed: u32,
    /// A second outline drawn around this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outer: Option<Box<Sticker>>,
}
impl<'de> Deserialize<'de> for Sticker {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Sticker, D::Error> {
        use serde::de::Error;
        #[derive(Deserialize)]
        struct One {
            #[serde(default = "d_outline", deserialize_with = "de_num")]
            width: f32,
            #[serde(default = "d_rough", deserialize_with = "de_num")]
            rough: f32,
            #[serde(default = "d_paper", deserialize_with = "de_rgb")]
            color: Rgb,
            #[serde(default, deserialize_with = "de_seed")]
            seed: u32,
            #[serde(default)]
            outer: Option<Box<Sticker>>,
        }
        let one = |o: One| Sticker { width: o.width, rough: o.rough, color: o.color, seed: o.seed, outer: o.outer };
        match serde_json::Value::deserialize(d)? {
            serde_json::Value::Array(v) => {
                // [inner, outer, ...]: each wraps the one before
                let mut it = v.into_iter().rev().map(|x| serde_json::from_value::<One>(x).map(one).map_err(D::Error::custom));
                let mut acc = it.next().ok_or_else(|| D::Error::custom("empty sticker list"))??;
                for s in it {
                    let mut s = s?;
                    s.outer = Some(Box::new(acc));
                    acc = s;
                }
                Ok(acc)
            }
            v => serde_json::from_value::<One>(v).map(one).map_err(D::Error::custom),
        }
    }
}
fn de_seed<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    de_num(d).map(|v| v.max(0.0).round() as u32)
}
impl Sticker {
    /// Widths and roughness times k (outer outlines too).
    pub fn scale(&mut self, k: f32) {
        self.width *= k;
        self.rough *= k;
        if let Some(o) = &mut self.outer {
            o.scale(k);
        }
    }
    /// Inner plus outer widths (and roughness): how far the outlines reach.
    pub fn reach(&self) -> f32 {
        self.width + self.rough + self.outer.as_ref().map_or(0.0, |o| o.reach())
    }
}
fn d_outline() -> f32 {
    8.0
}
fn d_rough() -> f32 {
    3.0
}
fn d_paper() -> Rgb {
    [250, 247, 238]
}
impl Default for Sticker {
    fn default() -> Self {
        Sticker { width: 8.0, rough: 3.0, color: d_paper(), seed: 0, outer: None }
    }
}

/// Flat drop shadow, offset in screen px (kit.py put(): 12, 15, 0.42).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Shadow {
    pub dx: Track<f32>,
    pub dy: Track<f32>,
    pub alpha: Track<f32>,
    /// Blur in screen px.
    #[serde(default = "d_blur")]
    pub blur: f32,
    #[serde(default = "d_shadow_col", deserialize_with = "crate::scene::de_rgb")]
    pub color: Rgb,
}
fn d_blur() -> f32 {
    2.0
}
fn d_shadow_col() -> Rgb {
    [10, 8, 6]
}
impl Default for Shadow {
    fn default() -> Self {
        Shadow::new(12.0, 15.0, 0.42)
    }
}
impl Shadow {
    pub fn new(dx: f32, dy: f32, alpha: f32) -> Shadow {
        Shadow { dx: Track::constant(dx), dy: Track::constant(dy), alpha: Track::constant(alpha), blur: 2.0, color: d_shadow_col() }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Prop {
    X,
    Y,
    Rotation,
    Scale,
    Opacity,
}

/// value += amp * sin(2π hz t + phase)
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Wobble {
    pub prop: Prop,
    pub amp: f32,
    pub hz: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub phase: f32,
}
impl Wobble {
    pub fn at(&self, t: f32) -> f32 {
        self.amp * (std::f32::consts::TAU * self.hz * t + self.phase).sin()
    }
}

impl Scene {
    pub fn load(path: &Path) -> anyhow::Result<Scene> {
        let s = std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("reading {}: {e}", path.display()))?;
        let raw: serde_json::Value = serde_json::from_str(&s).map_err(|e| anyhow::anyhow!("parsing {}: {e}", path.display()))?;
        let scene: Scene = if crate::component::is_component(&raw) {
            // a component: shown with its defaults
            crate::component::instantiate(&Arc::new(raw), &Default::default(), 0.0).map_err(|e| anyhow::anyhow!("parsing {}: {e:#}", path.display()))?
        } else {
            serde_json::from_value(raw).map_err(|e| anyhow::anyhow!("parsing {}: {e}", path.display()))?
        };
        if scene.version > FORMAT_VERSION {
            anyhow::bail!("{} is scene format v{}, this build reads up to v{}", path.display(), scene.version, FORMAT_VERSION);
        }
        Ok(scene)
    }
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        let s = serde_json::to_string_pretty(self)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, s + "\n")?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
    /// Track of layer i (its index when it has none).
    pub fn track_of(&self, i: usize) -> u32 {
        self.layers[i].track.unwrap_or(i as u32)
    }
    /// Give every layer an explicit track, numbered 0.. with no gaps, keeping
    /// the current stacking.
    pub fn normalize_tracks(&mut self) {
        let mut used: Vec<u32> = (0..self.layers.len()).map(|i| self.track_of(i)).collect();
        let mut distinct = used.clone();
        distinct.sort();
        distinct.dedup();
        for (i, u) in used.iter_mut().enumerate() {
            let n = distinct.binary_search(u).unwrap() as u32;
            self.layers[i].track = Some(n);
        }
    }
    pub fn track_count(&self) -> u32 {
        (0..self.layers.len()).map(|i| self.track_of(i) + 1).max().unwrap_or(0)
    }
    /// Does [t0, t1) overlap any clip on `track` other than `skip`?
    pub fn track_busy(&self, track: u32, t0: f32, t1: f32, skip: &[usize]) -> bool {
        (0..self.layers.len()).any(|i| {
            !skip.contains(&i) && self.track_of(i) == track && {
                let l = &self.layers[i];
                t0 < l.end(self.duration) - 1e-4 && l.t_in < t1 - 1e-4
            }
        })
    }
    pub fn frame_count(&self) -> usize {
        (self.duration * self.fps).round().max(1.0) as usize
    }
    /// A copy with no layers (cheap: for nested scenes built from some of these layers).
    pub fn clone_shallow(&self) -> Scene {
        let layers = Vec::new();
        Scene { layers, version: self.version, width: self.width, height: self.height, fps: self.fps, duration: self.duration, fit_length: self.fit_length, background: self.background, camera: self.camera.clone(), effects: self.effects.clone(), audio: None, words: self.words.clone(), sounds: vec![], music: None, vo: None, master: None, bed: None, markers: vec![], notes: String::new(), post: vec![], params: vec![], template: None, extra: Default::default() }
    }
    pub fn layer(&self, id: &str) -> Option<&Layer> {
        self.layers.iter().find(|l| l.id == id)
    }
    /// A layer id not yet used, from a base name.
    pub fn fresh_id(&self, base: &str) -> String {
        if self.layer(base).is_none() {
            return base.to_string();
        }
        (2..).map(|i| format!("{base}_{i}")).find(|id| self.layer(id).is_none()).unwrap()
    }
}

/// The asset root scene paths are relative to: the nearest ancestor with
/// assets/ and scripts/ (a repo), library.json or project.json.
pub fn find_root(start: &Path) -> PathBuf {
    let start = std::fs::canonicalize(start).unwrap_or_else(|_| start.to_path_buf());
    let mut p: Option<&Path> = Some(if start.is_file() { start.parent().unwrap() } else { &start });
    while let Some(d) = p {
        // a repo (assets + scripts), a workspace or standalone project with
        // its own library, or a project made by the editor with its own assets
        if d.join("assets").is_dir() && (d.join("scripts").is_dir() || d.join(crate::library::FILE_NAME).is_file() || d.join(crate::project::MANIFEST).is_file()) {
            return d.to_path_buf();
        }
        p = d.parent();
    }
    std::env::current_dir().unwrap_or_default()
}
