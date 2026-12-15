//! Per-layer effect stacks, masks and track mattes.
//!
//! Like After Effects, a layer's effects run on its own pixels in layer px,
//! before its transform: the layer's texture goes through the stack (blur,
//! RGB split, gradient map, dither, ...), then its masks and its track matte,
//! and the result is an ordinary texture that both compositors draw. That
//! keeps the CPU and GPU pictures identical by construction. Adjustment
//! layers run the same stack over everything drawn below them (in output px).
//!
//! An effect is `{"type": "blur", "radius": 12, "mix": 0.5}`: every numeric
//! parameter is a track (keys or an expression), `mix` blends the result with
//! the input and `enabled: false` switches it off. `EFFECTS` lists the types
//! and their parameters (the editor builds its rows from it, `cutout check`
//! validates against it).

use crate::anim::{Track, Vec2};
use crate::scene::Rgba;
use crate::shape::{eval_stops, sorted_stops, Stop};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

// ---------------------------------------------------------------------------
// schema

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PKind {
    Num,
    Vec2,
    /// [r, g, b, a] 0..255
    Color,
    /// Gradient stops `[[pos, [r,g,b,a]], ...]`.
    Stops,
    /// Curve points `[[x, y], ...]` in 0..1.
    Points,
    Choice(&'static [&'static str]),
    Bool,
    /// An expression (the `expr` effect's channels).
    Text,
}

#[derive(Clone, Copy, Debug)]
pub enum PDefault {
    N(f32),
    V(f32, f32),
    C([u8; 4]),
    S(&'static [(f32, [u8; 4])]),
    P(&'static [[f32; 2]]),
    Ch(&'static str),
    B(bool),
    T(&'static str),
}

#[derive(Clone, Copy, Debug)]
pub struct ParamDef {
    pub name: &'static str,
    pub kind: PKind,
    pub default: PDefault,
    /// Slider range in the editor (values outside are allowed).
    pub min: f32,
    pub max: f32,
    /// A length in px (scaled with the output on adjustment layers).
    pub px: bool,
    pub help: &'static str,
}

#[derive(Clone, Copy, Debug)]
pub struct EffectDef {
    pub name: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub params: &'static [ParamDef],
}

const fn num(name: &'static str, d: f32, min: f32, max: f32, help: &'static str) -> ParamDef {
    ParamDef { name, kind: PKind::Num, default: PDefault::N(d), min, max, px: false, help }
}
const fn pxn(name: &'static str, d: f32, min: f32, max: f32, help: &'static str) -> ParamDef {
    ParamDef { name, kind: PKind::Num, default: PDefault::N(d), min, max, px: true, help }
}
const fn v2(name: &'static str, x: f32, y: f32, help: &'static str) -> ParamDef {
    ParamDef { name, kind: PKind::Vec2, default: PDefault::V(x, y), min: -1e4, max: 1e4, px: false, help }
}
const fn pxv(name: &'static str, x: f32, y: f32, help: &'static str) -> ParamDef {
    ParamDef { name, kind: PKind::Vec2, default: PDefault::V(x, y), min: -1e4, max: 1e4, px: true, help }
}
const fn color(name: &'static str, c: [u8; 4], help: &'static str) -> ParamDef {
    ParamDef { name, kind: PKind::Color, default: PDefault::C(c), min: 0.0, max: 255.0, px: false, help }
}
const fn choice(name: &'static str, opts: &'static [&'static str], help: &'static str) -> ParamDef {
    ParamDef { name, kind: PKind::Choice(opts), default: PDefault::Ch(opts[0]), min: 0.0, max: 0.0, px: false, help }
}
const fn flag(name: &'static str, d: bool, help: &'static str) -> ParamDef {
    ParamDef { name, kind: PKind::Bool, default: PDefault::B(d), min: 0.0, max: 1.0, px: false, help }
}
const fn stops(name: &'static str, d: &'static [(f32, [u8; 4])], help: &'static str) -> ParamDef {
    ParamDef { name, kind: PKind::Stops, default: PDefault::S(d), min: 0.0, max: 1.0, px: false, help }
}
const fn points(name: &'static str, d: &'static [[f32; 2]], help: &'static str) -> ParamDef {
    ParamDef { name, kind: PKind::Points, default: PDefault::P(d), min: 0.0, max: 1.0, px: false, help }
}
const fn text(name: &'static str, d: &'static str, help: &'static str) -> ParamDef {
    ParamDef { name, kind: PKind::Text, default: PDefault::T(d), min: 0.0, max: 0.0, px: false, help }
}

const EDGES: &[&str] = &["default", "transparent", "clamp", "wrap", "mirror"];
const EDGE: ParamDef = choice("edge", EDGES, "what is sampled past the layer's edge: default (transparent on layers, clamp on adjustment layers and post), nothing, the edge pixels (full-frame pictures), a tile or a mirror");
const CHANNELS: &[&str] = &["rgb", "r", "g", "b", "a"];
const CENTER: ParamDef = v2("center", 0.5, 0.5, "as a fraction of the layer (0.5, 0.5 = middle)");
const STEPS: ParamDef = num("steps", 0.0, 0.0, 64.0, "samples (0 = enough for the length; kit.py uses 6-7)");
const GREY: &[(f32, [u8; 4])] = &[(0.0, [0, 0, 0, 255]), (1.0, [255, 255, 255, 255])];
/// The iblis film-burn ramp (edit.py _BURN_STOPS).
pub const BURN: &[(f32, [u8; 4])] = &[(0.0, [0, 0, 0, 255]), (0.25, [190, 10, 0, 255]), (0.5, [255, 70, 0, 255]), (0.75, [255, 215, 70, 255]), (1.0, [255, 252, 238, 255])];
const IDENTITY_CURVE: &[[f32; 2]] = &[[0.0, 0.0], [1.0, 1.0]];

/// Every effect type and its parameters (plus `mix` and `enabled`, which all have).
pub const EFFECTS: &[EffectDef] = &[
    EffectDef { name: "blur", label: "Gaussian blur", help: "Soften the layer (radius = gaussian sigma in px)", params: &[pxn("radius", 8.0, 0.0, 200.0, "sigma, px"), EDGE] },
    EffectDef {
        name: "directional_blur",
        label: "Directional blur",
        help: "Motion blur along a line (kit.py directional_blur)",
        params: &[num("angle", 0.0, -180.0, 180.0, "degrees, 0 = horizontal"), pxn("length", 30.0, 0.0, 400.0, "px, the whole smear"), STEPS, EDGE],
    },
    EffectDef {
        name: "radial_blur",
        label: "Zoom blur",
        help: "Radial zoom streaks from a point (kit.py radial_zoom_blur, beat_hit)",
        params: &[CENTER, num("amount", 0.1, 0.0, 1.0, "extra zoom of the farthest sample (0.1 = 10%)"), STEPS, EDGE],
    },
    EffectDef { name: "spin_blur", label: "Spin blur", help: "Rotational smear about a point (kit.py rotational_blur)", params: &[CENTER, num("angle", 12.0, -180.0, 180.0, "degrees, the whole sweep"), STEPS, EDGE] },
    EffectDef {
        name: "chromatic",
        label: "RGB split",
        help: "Shift the color channels apart (kit.py chromatic_aberration)",
        params: &[
            pxv("r", 8.0, 0.0, "red offset, px (radial: x is px at the corner)"),
            pxv("g", 0.0, 0.0, "green offset"),
            pxv("b", -8.0, 0.0, "blue offset"),
            choice("mode", &["directional", "radial"], "shift every pixel the same, or outward from the center (lens fringing)"),
            CENTER,
            EDGE,
        ],
    },
    EffectDef {
        name: "displace",
        label: "Noise displace",
        help: "Push pixels around with smooth noise (heat haze, wobbly paper, water)",
        params: &[pxn("amp", 10.0, 0.0, 200.0, "px"), pxn("scale", 80.0, 1.0, 1000.0, "noise feature size, px"), num("speed", 1.0, 0.0, 20.0, "how fast the noise changes"), num("octaves", 2.0, 1.0, 6.0, ""), num("seed", 0.0, 0.0, 100.0, ""), EDGE],
    },
    EffectDef {
        name: "hue_shift",
        label: "Hue / saturation",
        help: "Turn the hue, scale saturation, lift lightness",
        params: &[num("hue", 0.0, -180.0, 180.0, "degrees"), num("saturation", 1.0, 0.0, 3.0, "multiplier"), num("lightness", 0.0, -1.0, 1.0, "added")],
    },
    EffectDef { name: "posterize", label: "Posterize", help: "Fewer color levels per channel", params: &[num("levels", 4.0, 2.0, 32.0, "levels per channel")] },
    EffectDef {
        name: "dither",
        label: "Ordered dither",
        help: "4x4 Bayer dither in chunky cells (draft_reel.py dithered: mode alpha)",
        params: &[
            choice("mode", &["alpha", "color"], "alpha: keep pixels whose cell threshold is under `keep`; color: dither each channel to `levels`"),
            pxn("px", 6.0, 1.0, 64.0, "cell size, px"),
            num("keep", 0.5, 0.0, 1.0, "coverage kept (alpha mode)"),
            num("levels", 2.0, 2.0, 16.0, "levels per channel (color mode)"),
        ],
    },
    EffectDef { name: "pixelate", label: "Pixelate", help: "Average into square blocks (pair with layer `sampling: nearest` for crisp scaling)", params: &[pxn("size", 12.0, 1.0, 200.0, "block size, px")] },
    EffectDef {
        name: "threshold",
        label: "Threshold",
        help: "Two colors split at a luma level",
        params: &[num("level", 0.5, 0.0, 1.0, ""), num("softness", 0.0, 0.0, 0.5, ""), color("low", [0, 0, 0, 255], ""), color("high", [255, 255, 255, 255], "")],
    },
    EffectDef { name: "invert", label: "Invert", help: "Negative (kit.py impact_frame invert: add levels to push it)", params: &[choice("channel", CHANNELS, "")] },
    EffectDef {
        name: "levels",
        label: "Levels",
        help: "Input black/white, gamma, output black/white (0..1)",
        params: &[
            num("in_black", 0.0, 0.0, 1.0, ""),
            num("in_white", 1.0, 0.0, 1.0, ""),
            num("gamma", 1.0, 0.1, 5.0, ">1 brightens mids"),
            num("out_black", 0.0, 0.0, 1.0, ""),
            num("out_white", 1.0, 0.0, 1.0, ""),
            choice("channel", CHANNELS, ""),
        ],
    },
    EffectDef { name: "curves", label: "Curves", help: "A smooth tone curve through points [[in, out], ...] in 0..1", params: &[points("points", IDENTITY_CURVE, ""), choice("channel", CHANNELS, "")] },
    EffectDef { name: "gradient_map", label: "Gradient map", help: "Luma through a color ramp (iblis film burn: stops black, red, orange, yellow, white)", params: &[stops("stops", GREY, "")] },
    EffectDef {
        name: "bloom",
        label: "Bloom",
        help: "Bright parts glow (kit.py bloom_glow: threshold 150/255, radius 24, intensity 0.85)",
        params: &[num("threshold", 0.6, 0.0, 1.0, ""), pxn("radius", 24.0, 0.0, 200.0, "sigma, px"), num("intensity", 0.85, 0.0, 4.0, "")],
    },
    EffectDef {
        name: "noise",
        label: "Grain",
        help: "Gaussian grain on the layer (std dev `amount` in 0..1 units)",
        params: &[num("amount", 0.05, 0.0, 0.5, ""), pxn("size", 1.0, 1.0, 16.0, "grain cell, px"), num("speed", 12.0, 0.0, 60.0, "new grain per second (0 = still)"), flag("mono", true, "same grain on every channel"), num("seed", 0.0, 0.0, 100.0, "")],
    },
    EffectDef {
        name: "vignette",
        label: "Vignette",
        help: "rgb *= clamp(scale·(1 − amount·(wx·|x|^power + wy·|y|^power)), min, max), x and y −1..1 across the layer. kit.py crt_grade: wx 1, wy 1, min 0.14; backdrops vgm: amount 0.32, wx 0.55, wy 0.45, scale = dim, coords linspace",
        params: &[
            num("amount", 0.35, 0.0, 4.0, ""),
            num("wx", 0.6, 0.0, 4.0, "x weight"),
            num("wy", 0.5, 0.0, 4.0, "y weight"),
            num("power", 2.0, 0.1, 8.0, "2 = round falloff"),
            num("scale", 1.0, 0.0, 4.0, "overall multiplier (backdrops.py dim)"),
            num("min", 0.0, 0.0, 4.0, "clip the factor below"),
            num("max", 1.0, 0.0, 4.0, "clip the factor above"),
            choice("coords", &["center", "linspace"], "center: pixel centers (scene vignette); linspace: np.linspace(-1, 1, w), corners exactly ±1"),
            color("color", [0, 0, 0, 255], "what it fades to"),
        ],
    },
    EffectDef {
        name: "color_key",
        label: "Color key",
        help: "Make one color transparent (green screen)",
        params: &[
            color("color", [0, 255, 0, 255], ""),
            num("tolerance", 0.15, 0.0, 1.0, "distance that keys fully"),
            num("softness", 0.1, 0.0, 1.0, "fade beyond the tolerance"),
            pxn("dilate", 0.0, -32.0, 32.0, "grow the keyed-out area by this many px (eats fringes; negative shrinks it)"),
            pxn("blur", 0.0, 0.0, 32.0, "soften the key's edge (Gaussian sigma, px)"),
        ],
    },
    EffectDef {
        name: "luma_key",
        label: "Luma key",
        help: "Make dark (or with invert, bright) pixels transparent",
        params: &[num("threshold", 0.1, 0.0, 1.0, ""), num("softness", 0.1, 0.0, 1.0, ""), flag("invert", false, "key out the bright parts")],
    },
    EffectDef { name: "fill", label: "Fill", help: "Paint the layer one color, keeping its alpha (use mix to tint)", params: &[color("color", [214, 40, 40, 255], "")] },
    EffectDef { name: "scanlines", label: "Scanlines", help: "CRT rows (kit.py crt_grade: period 4, depth 0.24)", params: &[pxn("period", 4.0, 2.0, 32.0, "px"), num("depth", 0.24, 0.0, 1.0, "")] },
    EffectDef { name: "morph", label: "Grow / shrink", help: "Dilate (radius > 0) or erode (< 0) the layer (cv2.dilate / erode)", params: &[pxn("radius", 3.0, -50.0, 50.0, "px")] },
    EffectDef {
        name: "glitch",
        label: "Glitch slices",
        help: "Torn horizontal slices, some inverted, with an RGB split (kit.py glitch_slices; key `seed` per frame)",
        params: &[pxn("amount", 120.0, 0.0, 600.0, "largest slice shift, px"), num("slices", 18.0, 0.0, 64.0, ""), pxn("height", 110.0, 4.0, 400.0, "tallest slice, px"), num("invert", 0.35, 0.0, 1.0, "chance a slice inverts"), pxn("split", 12.0, 0.0, 80.0, "RGB split, px"), num("seed", 1.0, 0.0, 1000.0, "")],
    },
    EffectDef {
        name: "expr",
        label: "Pixel expression",
        help: "Per-pixel expressions for r, g, b, a (straight, 0..1). Variables x y (layer px), u v (0..1), w h, r g b a, t lt …; sample(c, x, y) reads the input",
        params: &[text("r", "r", ""), text("g", "g", ""), text("b", "b", ""), text("a", "a", "")],
    },
    EffectDef {
        name: "shader",
        label: "Custom shader",
        help: "WGSL `fn shade(uv, px) -> vec4<f32>` run over the layer (input(uv) reads it); code inline or a .wgsl path. See README: Custom shaders",
        params: &[
            text("code", "fn shade(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32> {\n    return input(uv);\n}", "WGSL, or a path ending in .wgsl"),
            num("p0", 0.0, -1e6, 1e6, "param(0)"),
            num("p1", 0.0, -1e6, 1e6, "param(1)"),
            num("p2", 0.0, -1e6, 1e6, "param(2)"),
            num("p3", 0.0, -1e6, 1e6, "param(3)"),
            num("p4", 0.0, -1e6, 1e6, "param(4)"),
            num("p5", 0.0, -1e6, 1e6, "param(5)"),
            num("p6", 0.0, -1e6, 1e6, "param(6)"),
            num("p7", 0.0, -1e6, 1e6, "param(7)"),
            num("p8", 0.0, -1e6, 1e6, "param(8)"),
            num("p9", 0.0, -1e6, 1e6, "param(9)"),
            num("p10", 0.0, -1e6, 1e6, "param(10)"),
            num("p11", 0.0, -1e6, 1e6, "param(11)"),
            num("p12", 0.0, -1e6, 1e6, "param(12)"),
            num("p13", 0.0, -1e6, 1e6, "param(13)"),
            num("p14", 0.0, -1e6, 1e6, "param(14)"),
            num("p15", 0.0, -1e6, 1e6, "param(15)"),
            color("c0", [255, 255, 255, 255], "u.colors[0]"),
            color("c1", [0, 0, 0, 255], "u.colors[1]"),
            color("c2", [255, 0, 0, 255], "u.colors[2]"),
            color("c3", [0, 0, 255, 255], "u.colors[3]"),
            EDGE,
        ],
    },
];

pub const MIX: ParamDef = num("mix", 1.0, 0.0, 1.0, "blend of the result with the input");

pub fn def(name: &str) -> Option<&'static EffectDef> {
    EFFECTS.iter().find(|d| d.name == name)
}

impl EffectDef {
    pub fn param(&self, name: &str) -> Option<&'static ParamDef> {
        if name == "mix" {
            return Some(&MIX);
        }
        self.params.iter().find(|p| p.name == name)
    }
    /// Its params with `mix` last.
    pub fn all_params(&self) -> impl Iterator<Item = &'static ParamDef> {
        self.params.iter().chain(std::iter::once(&MIX))
    }
}

// ---------------------------------------------------------------------------
// scene format

/// One parameter's stored value.
#[derive(Clone, Debug, PartialEq)]
pub enum Param {
    Num(Track<f32>),
    Vec2(Track<Vec2>),
    Color(Rgba),
    Stops(Vec<Stop>),
    Points(Vec<Vec2>),
    Choice(String),
    Bool(bool),
    Text(String),
    /// Not a known parameter (or not in the expected form); kept as written.
    Raw(serde_json::Value),
}

impl Param {
    pub fn default_for(d: &ParamDef) -> Param {
        match d.default {
            PDefault::N(v) => Param::Num(Track::constant(v)),
            PDefault::V(x, y) => Param::Vec2(Track::constant([x, y])),
            PDefault::C(c) => Param::Color(c),
            PDefault::S(s) => Param::Stops(s.to_vec()),
            PDefault::P(p) => Param::Points(p.to_vec()),
            PDefault::Ch(c) => Param::Choice(c.to_string()),
            PDefault::B(b) => Param::Bool(b),
            PDefault::T(s) => Param::Text(s.to_string()),
        }
    }
    fn parse(d: &ParamDef, v: &serde_json::Value) -> Param {
        let raw = || Param::Raw(v.clone());
        match d.kind {
            PKind::Num => serde_json::from_value(v.clone()).map(Param::Num).unwrap_or_else(|_| raw()),
            PKind::Vec2 => serde_json::from_value(v.clone()).map(Param::Vec2).unwrap_or_else(|_| raw()),
            PKind::Color => serde_json::from_value::<Rgba>(v.clone())
                .or_else(|_| serde_json::from_value::<[u8; 3]>(v.clone()).map(|c| [c[0], c[1], c[2], 255]))
                .map(Param::Color)
                .unwrap_or_else(|_| raw()),
            PKind::Stops => serde_json::from_value(v.clone()).map(Param::Stops).unwrap_or_else(|_| raw()),
            PKind::Points => serde_json::from_value(v.clone()).map(Param::Points).unwrap_or_else(|_| raw()),
            PKind::Choice(opts) => match v.as_str() {
                Some(s) if opts.contains(&s) => Param::Choice(s.to_string()),
                _ => raw(),
            },
            PKind::Bool => v.as_bool().map(Param::Bool).unwrap_or_else(raw),
            PKind::Text => match v {
                serde_json::Value::String(s) => Param::Text(s.clone()),
                serde_json::Value::Number(n) => Param::Text(n.to_string()),
                _ => raw(),
            },
        }
    }
    fn to_json(&self) -> serde_json::Value {
        match self {
            Param::Num(t) => serde_json::to_value(t).unwrap(),
            Param::Vec2(t) => serde_json::to_value(t).unwrap(),
            Param::Color(c) => serde_json::to_value(c).unwrap(),
            Param::Stops(s) => serde_json::to_value(s).unwrap(),
            Param::Points(p) => serde_json::to_value(p).unwrap(),
            Param::Choice(s) | Param::Text(s) => serde_json::Value::String(s.clone()),
            Param::Bool(b) => serde_json::Value::Bool(*b),
            Param::Raw(v) => v.clone(),
        }
    }
}

/// One effect in a layer's stack.
#[derive(Clone, Debug, PartialEq)]
pub struct Effect {
    pub kind: String,
    pub enabled: bool,
    /// Parameters as written, in order (missing ones take their defaults).
    pub params: Vec<(String, Param)>,
}

impl Effect {
    /// A new effect with every parameter at its default.
    pub fn new(kind: &str) -> Effect {
        let params = def(kind).map(|d| d.params.iter().map(|p| (p.name.to_string(), Param::default_for(p))).collect()).unwrap_or_default();
        Effect { kind: kind.to_string(), enabled: true, params }
    }
    pub fn def(&self) -> Option<&'static EffectDef> {
        def(&self.kind)
    }
    pub fn get(&self, name: &str) -> Option<&Param> {
        self.params.iter().find(|p| p.0 == name).map(|p| &p.1)
    }
    /// The parameter, added at its default if it isn't stored yet.
    pub fn get_mut(&mut self, name: &str) -> Option<&mut Param> {
        if !self.params.iter().any(|p| p.0 == name) {
            let d = self.def()?.param(name)?;
            self.params.push((name.to_string(), Param::default_for(d)));
        }
        self.params.iter_mut().find(|p| p.0 == name).map(|p| &mut p.1)
    }
    /// Number/point tracks of this effect, by name (for the timeline).
    pub fn tracks(&self) -> Vec<&str> {
        let Some(d) = self.def() else { return vec![] };
        d.all_params().filter(|p| matches!(p.kind, PKind::Num | PKind::Vec2)).map(|p| p.name).collect()
    }
}

impl Serialize for Effect {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut m = s.serialize_map(None)?;
        m.serialize_entry("type", &self.kind)?;
        if !self.enabled {
            m.serialize_entry("enabled", &false)?;
        }
        for (k, v) in &self.params {
            m.serialize_entry(k, &v.to_json())?;
        }
        m.end()
    }
}

impl<'de> Deserialize<'de> for Effect {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Effect, D::Error> {
        use serde::de::Error;
        let m = serde_json::Map::<String, serde_json::Value>::deserialize(d)?;
        let kind = m.get("type").and_then(|v| v.as_str()).ok_or_else(|| D::Error::custom("an effect needs a \"type\""))?.to_string();
        let enabled = m.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
        let dd = def(&kind);
        let params = m
            .iter()
            .filter(|(k, _)| *k != "type" && *k != "enabled")
            .map(|(k, v)| {
                let p = match dd.and_then(|d| d.param(k)) {
                    Some(pd) => Param::parse(pd, v),
                    None => Param::Raw(v.clone()),
                };
                (k.clone(), p)
            })
            .collect();
        Ok(Effect { kind, enabled, params })
    }
}

/// A shape that cuts the layer: filled path in layer px (rect/ellipse box,
/// or points), placed with its own position/anchor/scale/rotation.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Mask {
    /// The path: `"ellipse"` / `"rect"` with `size` (and `radius`) beside it,
    /// or a full shape `{"path": "polygon", "points": [...]}`.
    pub shape: crate::shape::ShapeSpec,
    /// Where the shape's anchor sits, layer px.
    #[serde(default = "zero2", skip_serializing_if = "is_zero2")]
    pub position: Track<Vec2>,
    /// The shape's own pivot as a fraction of its box ([0, 0] top-left).
    #[serde(default = "zero2", skip_serializing_if = "is_zero2")]
    pub anchor: Track<Vec2>,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub scale: Track<f32>,
    #[serde(default = "zero", skip_serializing_if = "is_zero")]
    pub rotation: Track<f32>,
    /// Soft edge: gaussian sigma in layer px.
    #[serde(default = "zero", skip_serializing_if = "is_zero")]
    pub feather: Track<f32>,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub opacity: Track<f32>,
    #[serde(default, skip_serializing_if = "crate::scene::is_false")]
    pub invert: bool,
    /// How it combines with the masks before it (the first one sets the coverage).
    #[serde(default, skip_serializing_if = "MaskMode::is_add")]
    pub mode: MaskMode,
}
fn zero2() -> Track<Vec2> {
    Track::constant([0.0, 0.0])
}
fn is_zero2(t: &Track<Vec2>) -> bool {
    t.is_const(&[0.0, 0.0])
}
fn one() -> Track<f32> {
    Track::constant(1.0)
}
fn is_one(t: &Track<f32>) -> bool {
    t.is_const(&1.0)
}
fn zero() -> Track<f32> {
    Track::constant(0.0)
}
fn is_zero(t: &Track<f32>) -> bool {
    t.is_const(&0.0)
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum MaskMode {
    #[default]
    Add,
    Subtract,
    Intersect,
}
impl MaskMode {
    pub fn is_add(&self) -> bool {
        *self == MaskMode::Add
    }
    pub const ALL: [MaskMode; 3] = [MaskMode::Add, MaskMode::Subtract, MaskMode::Intersect];
    pub fn label(&self) -> &'static str {
        match self {
            MaskMode::Add => "add",
            MaskMode::Subtract => "subtract",
            MaskMode::Intersect => "intersect",
        }
    }
}

impl Default for Mask {
    fn default() -> Self {
        Mask {
            shape: crate::shape::ShapeSpec { path: crate::shape::PathKind::Ellipse, size: Track::constant([400.0, 400.0]), ..Default::default() },
            position: zero2(),
            anchor: zero2(),
            scale: one(),
            rotation: zero(),
            feather: zero(),
            opacity: one(),
            invert: false,
            mode: MaskMode::Add,
        }
    }
}

/// `mask` in JSON: one mask object or a list of them.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Masks(pub Vec<Mask>);
impl Masks {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}
impl std::ops::Deref for Masks {
    type Target = Vec<Mask>;
    fn deref(&self) -> &Vec<Mask> {
        &self.0
    }
}
impl std::ops::DerefMut for Masks {
    fn deref_mut(&mut self) -> &mut Vec<Mask> {
        &mut self.0
    }
}
impl Serialize for Masks {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if self.0.len() == 1 {
            self.0[0].serialize(s)
        } else {
            self.0.serialize(s)
        }
    }
}
impl<'de> Deserialize<'de> for Masks {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Masks, D::Error> {
        use serde::de::Error;
        // parse by hand so errors name the real problem (not "no variant matched")
        match serde_json::Value::deserialize(d)? {
            serde_json::Value::Array(v) => v.into_iter().map(|m| serde_json::from_value(m).map_err(D::Error::custom)).collect::<Result<_, _>>().map(Masks),
            v => serde_json::from_value(v).map(|m| Masks(vec![m])).map_err(D::Error::custom),
        }
    }
}

impl<'de> Deserialize<'de> for Mask {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Mask, D::Error> {
        use serde::de::Error;
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum ShapeIn {
            Name(crate::shape::PathKind),
            Spec(Box<crate::shape::ShapeSpec>),
        }
        #[derive(Deserialize)]
        struct Repr {
            shape: serde_json::Value,
            #[serde(default)]
            size: Option<Track<Vec2>>,
            #[serde(default)]
            radius: Option<f32>,
            #[serde(default)]
            points: Option<Vec<Track<Vec2>>>,
            #[serde(default = "zero2")]
            position: Track<Vec2>,
            #[serde(default = "zero2")]
            anchor: Track<Vec2>,
            #[serde(default = "one")]
            scale: Track<f32>,
            #[serde(default = "zero")]
            rotation: Track<f32>,
            #[serde(default = "zero")]
            feather: Track<f32>,
            #[serde(default = "one")]
            opacity: Track<f32>,
            #[serde(default)]
            invert: bool,
            #[serde(default)]
            mode: MaskMode,
        }
        let r = Repr::deserialize(d)?;
        let shape_in: ShapeIn = serde_json::from_value(r.shape.clone()).map_err(|_| D::Error::custom(format!("mask shape {} is not a path name (rect, ellipse, polygon, ...) or a shape object", r.shape)))?;
        let mut shape = match shape_in {
            ShapeIn::Name(p) => crate::shape::ShapeSpec { path: p, fill: None, ..Default::default() },
            ShapeIn::Spec(s) => *s,
        };
        if let Some(s) = r.size {
            shape.size = s;
        }
        if let Some(x) = r.radius {
            shape.radius = x;
        }
        if let Some(p) = r.points {
            shape.points = p;
        }
        Ok(Mask { shape, position: r.position, anchor: r.anchor, scale: r.scale, rotation: r.rotation, feather: r.feather, opacity: r.opacity, invert: r.invert, mode: r.mode })
    }
}

/// Show this layer only where another layer is (AE track matte). The matte
/// layer itself isn't drawn unless `show`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Matte {
    pub layer: String,
    #[serde(default, skip_serializing_if = "MatteMode::is_alpha")]
    pub mode: MatteMode,
    #[serde(default, skip_serializing_if = "crate::scene::is_false")]
    pub show: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum MatteMode {
    #[default]
    Alpha,
    AlphaInverted,
    Luma,
    LumaInverted,
}
impl MatteMode {
    pub const ALL: [MatteMode; 4] = [MatteMode::Alpha, MatteMode::AlphaInverted, MatteMode::Luma, MatteMode::LumaInverted];
    pub fn is_alpha(&self) -> bool {
        *self == MatteMode::Alpha
    }
    pub fn label(&self) -> &'static str {
        match self {
            MatteMode::Alpha => "alpha",
            MatteMode::AlphaInverted => "alpha inverted",
            MatteMode::Luma => "luma",
            MatteMode::LumaInverted => "luma inverted",
        }
    }
}

/// One layer drawn as `count` copies. Each copy's transform gets `offset`:
/// a plain value is a step per copy (position and rotation add i×step, scale
/// and opacity multiply by step^i, time adds i×step), an expression is the
/// whole offset of copy i (`i` and `n` are the copy index and count, and the
/// layer's own expressions see them too).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Repeat {
    pub count: Track<f32>,
    #[serde(default, skip_serializing_if = "RepeatOffset::is_none")]
    pub offset: RepeatOffset,
    /// Draw the last copy at the back instead of the front.
    #[serde(default, skip_serializing_if = "crate::scene::is_false")]
    pub reverse: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RepeatOffset {
    #[serde(default = "zero2", skip_serializing_if = "is_zero2")]
    pub position: Track<Vec2>,
    #[serde(default = "zero", skip_serializing_if = "is_zero")]
    pub rotation: Track<f32>,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub scale: Track<f32>,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub opacity: Track<f32>,
    /// Seconds: copy i shows the layer as it is at t + offset (staggers, trails).
    #[serde(default = "zero", skip_serializing_if = "is_zero")]
    pub time: Track<f32>,
}
impl Default for RepeatOffset {
    fn default() -> Self {
        RepeatOffset { position: zero2(), rotation: zero(), scale: one(), opacity: one(), time: zero() }
    }
}
impl RepeatOffset {
    pub fn is_none(&self) -> bool {
        *self == RepeatOffset::default()
    }
}

/// One repeater copy's offsets, evaluated.
#[derive(Clone, Copy, Debug, Default)]
pub struct CopyOffset {
    pub position: Vec2,
    pub rotation: f32,
    pub scale: f32,
    pub opacity: f32,
    pub time: f32,
}

impl Repeat {
    pub fn count_at(&self, t: f32) -> usize {
        self.count.eval(t).floor().clamp(0.0, 10000.0) as usize
    }
    /// Copy i's offsets at t (call inside the copy's expression scope).
    pub fn copy(&self, i: usize, t: f32) -> CopyOffset {
        let k = i as f32;
        let o = &self.offset;
        let step2 = |tr: &Track<Vec2>| {
            let v = tr.eval(t);
            if tr.has_expr() {
                v
            } else {
                [v[0] * k, v[1] * k]
            }
        };
        let add = |tr: &Track<f32>| if tr.has_expr() { tr.eval(t) } else { tr.eval(t) * k };
        let mul = |tr: &Track<f32>| if tr.has_expr() { tr.eval(t) } else { tr.eval(t).powf(k) };
        CopyOffset { position: step2(&o.position), rotation: add(&o.rotation), scale: mul(&o.scale), opacity: mul(&o.opacity), time: add(&o.time) }
    }
}

/// How a layer's texture is sampled when drawn.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Sampling {
    #[default]
    Linear,
    /// Hard texel edges (pixel art scaled up).
    Nearest,
}
impl Sampling {
    pub fn is_linear(&self) -> bool {
        *self == Sampling::Linear
    }
}

/// `follow`: put the layer at a point along a path.
///
/// ```json
/// "follow": {"path": "orbit", "progress": "t/3", "orient": true, "loop": true}
/// "follow": {"path": [[100,800],[540,300],[980,800]], "progress": [{"t":0,"v":0},{"t":2,"v":1,"ease":"in_out"}]}
/// ```
/// `path` is a shape layer's id (its outline, with the layer's transform and
/// parents, in canvas px) or a polyline of canvas px. `progress` 0..1 is the
/// fraction of the path's length (`loop` wraps it, otherwise it's clamped).
/// `orient` adds the path's direction (degrees) to the rotation. A follower
/// with a parent gets the point in its parent's frame.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Follow {
    pub path: FollowPath,
    #[serde(default = "zero_progress")]
    pub progress: Track<f32>,
    #[serde(default, skip_serializing_if = "crate::scene::is_false")]
    pub orient: bool,
    #[serde(default, rename = "loop", skip_serializing_if = "crate::scene::is_false")]
    pub looped: bool,
    /// Close a polyline path back to its start.
    #[serde(default, skip_serializing_if = "crate::scene::is_false")]
    pub closed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum FollowPath {
    Layer(String),
    Points(Vec<Vec2>),
}

fn zero_progress() -> Track<f32> {
    Track::constant(0.0)
}

/// The point and direction (degrees) `frac` of the way along a polyline.
pub fn along(pts: &[Vec2], frac: f32) -> Option<(Vec2, f32)> {
    let seg_len = |a: Vec2, b: Vec2| ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt();
    let total: f32 = pts.windows(2).map(|w| seg_len(w[0], w[1])).sum();
    if pts.len() < 2 || total <= 0.0 {
        return pts.first().map(|p| (*p, 0.0));
    }
    let mut left = total * frac.clamp(0.0, 1.0);
    let last = pts.len() - 2;
    for (i, w) in pts.windows(2).enumerate() {
        let l = seg_len(w[0], w[1]);
        if l <= 0.0 && i < last {
            continue;
        }
        if left <= l || i == last {
            let k = (left / l.max(1e-9)).clamp(0.0, 1.0);
            let ang = (w[1][1] - w[0][1]).atan2(w[1][0] - w[0][0]).to_degrees();
            return Some(([w[0][0] + (w[1][0] - w[0][0]) * k, w[0][1] + (w[1][1] - w[0][1]) * k], ang));
        }
        left -= l;
    }
    None
}

/// A group layer: children (`parent` = this id) ride on its transform, placed
/// in the group's own px (0..size from its top-left, like a comp). With
/// `unit`, they are drawn together into one picture of `size` that gets this
/// layer's sticker, shadow, glow, effects and blend as one.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct GroupSpec {
    #[serde(default = "d_group_size")]
    pub size: Vec2,
    /// Draw the children as one picture (`isolate` is the same thing): one
    /// sticker/shadow for the lot, and add/screen blends inside mix with each
    /// other only, then the stack lands once. Comps are always isolated.
    #[serde(default, alias = "isolate", skip_serializing_if = "crate::scene::is_false")]
    pub unit: bool,
    /// Where children's positions are measured from: `corner` (the group's
    /// top-left; the default from scene format v2) or `anchor` (the group's
    /// anchor point, as v1 files did). Unset: by the scene's version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<GroupOrigin>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum GroupOrigin {
    Corner,
    Anchor,
}

impl GroupSpec {
    /// Are children measured from the group's top-left in a scene of this format version?
    pub fn corner_origin(&self, version: u32) -> bool {
        self.origin.map_or(version >= 2, |o| o == GroupOrigin::Corner)
    }
}
fn d_group_size() -> Vec2 {
    [1080.0, 1920.0]
}
impl Default for GroupSpec {
    fn default() -> Self {
        GroupSpec { size: d_group_size(), unit: false, origin: None }
    }
}

/// An adjustment layer: its effects (and masks) apply to everything drawn
/// below it while it's on; opacity mixes the result with the original.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct AdjustmentSpec {}

// ---------------------------------------------------------------------------
// evaluated values

/// A parameter at one time, defaults filled in.
#[derive(Clone, Debug, PartialEq)]
pub enum PVal {
    N(f32),
    V(Vec2),
    /// straight 0..1
    C([f32; 4]),
    S(Vec<Stop>),
    P(Vec<Vec2>),
    Ch(String),
    B(bool),
    T(String),
}

/// An effect with its parameters evaluated at one time.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectAt {
    pub kind: &'static str,
    pub vals: Vec<(&'static str, PVal)>,
    /// `mix` as a per-pixel expression (it uses x, y, u, v, w, h, r, g, b or a).
    pub pix_mix: Option<PixExpr>,
}

/// A compiled per-pixel expression, compared and hashed by its source.
#[derive(Clone)]
pub struct PixExpr(pub String, pub Arc<crate::expr::Expr>);
impl PartialEq for PixExpr {
    fn eq(&self, o: &Self) -> bool {
        self.0 == o.0
    }
}
impl std::fmt::Debug for PixExpr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self.0)
    }
}

/// Per-pixel variables: x, y, w, h in layer px, u, v = x/w, y/h, and the
/// pixel's straight color.
#[inline]
fn pixel_vars(base: &crate::expr::Vars, x: usize, y: usize, o: Vec2, size: Vec2, px: f32, p: [f32; 4]) -> crate::expr::Vars {
    use crate::expr::Var;
    let mut v = *base;
    let (lx, ly) = (x as f32 + 0.5 - o[0], y as f32 + 0.5 - o[1]);
    let k = px.max(1e-6);
    v.set(Var::X, (lx / k) as f64);
    v.set(Var::Y, (ly / k) as f64);
    v.set(Var::U, (lx / size[0].max(1.0)) as f64);
    v.set(Var::V, (ly / size[1].max(1.0)) as f64);
    v.set(Var::W, (size[0] / k) as f64);
    v.set(Var::H, (size[1] / k) as f64);
    let a = p[3];
    let c = if a > 1e-6 { [p[0] / a, p[1] / a, p[2] / a] } else { [0.0; 3] };
    v.set(Var::R, c[0] as f64);
    v.set(Var::G, c[1] as f64);
    v.set(Var::B, c[2] as f64);
    v.set(Var::A, a as f64);
    v
}

impl EffectAt {
    /// Leaves the picture as it is at these values (fully mixed out, or a blur
    /// with nothing to smear): editor playback skips such effects.
    pub fn is_noop(&self) -> bool {
        if self.pix_mix.is_none() && self.n("mix") <= 0.0 {
            return true;
        }
        match self.kind {
            "blur" => self.n("radius") == 0.0,
            "directional_blur" => self.n("length") == 0.0,
            "radial_blur" => self.n("amount") == 0.0,
            "spin_blur" => self.n("angle") == 0.0,
            "chromatic" => ["r", "g", "b"].iter().all(|c| self.v(c) == [0.0, 0.0]),
            "displace" => self.n("amp") == 0.0,
            _ => false,
        }
    }
    fn val(&self, n: &str) -> Option<&PVal> {
        self.vals.iter().find(|v| v.0 == n).map(|v| &v.1)
    }
    pub fn n(&self, n: &str) -> f32 {
        match self.val(n) {
            Some(PVal::N(v)) => *v,
            _ => 0.0,
        }
    }
    pub fn v(&self, n: &str) -> Vec2 {
        match self.val(n) {
            Some(PVal::V(v)) => *v,
            _ => [0.0, 0.0],
        }
    }
    pub fn c(&self, n: &str) -> [f32; 4] {
        match self.val(n) {
            Some(PVal::C(v)) => *v,
            _ => [0.0, 0.0, 0.0, 1.0],
        }
    }
    pub fn ch(&self, n: &str) -> &str {
        match self.val(n) {
            Some(PVal::Ch(v)) => v,
            _ => "",
        }
    }
    pub fn b(&self, n: &str) -> bool {
        matches!(self.val(n), Some(PVal::B(true)))
    }
    pub fn t(&self, n: &str) -> &str {
        match self.val(n) {
            Some(PVal::T(v)) => v,
            _ => "",
        }
    }
    fn stops(&self, n: &str) -> Vec<Stop> {
        match self.val(n) {
            Some(PVal::S(v)) => v.clone(),
            _ => vec![],
        }
    }
    fn points(&self, n: &str) -> Vec<Vec2> {
        match self.val(n) {
            Some(PVal::P(v)) => v.clone(),
            _ => vec![],
        }
    }
    fn edge(&self) -> EdgeMode {
        match self.ch("edge") {
            "clamp" => EdgeMode::Clamp,
            "wrap" => EdgeMode::Wrap,
            "mirror" => EdgeMode::Mirror,
            "transparent" => EdgeMode::Transparent,
            _ => EdgeMode::Default,
        }
    }
    /// A stable text for texture keys.
    pub fn key(&self) -> String {
        format!("{}{:?}{:?}", self.kind, self.vals, self.pix_mix)
    }
}

impl Effect {
    /// Evaluated at t (None when disabled or of an unknown type). `px` scales lengths.
    pub fn at(&self, t: f32, px: f32) -> Option<EffectAt> {
        if !self.enabled {
            return None;
        }
        let d = self.def()?;
        let vals = d
            .all_params()
            .map(|pd| {
                let stored = self.get(pd.name).filter(|p| !matches!(p, Param::Raw(_)));
                let dflt;
                let p = match stored {
                    Some(p) => p,
                    None => {
                        dflt = Param::default_for(pd);
                        &dflt
                    }
                };
                let k = if pd.px { px } else { 1.0 };
                let v = match p {
                    Param::Num(tr) => PVal::N(tr.eval(t) * k),
                    Param::Vec2(tr) => {
                        let v = tr.eval(t);
                        PVal::V([v[0] * k, v[1] * k])
                    }
                    Param::Color(c) => PVal::C(c.map(|x| x as f32 / 255.0)),
                    Param::Stops(s) => PVal::S(sorted_stops(s)),
                    Param::Points(p) => PVal::P(p.clone()),
                    Param::Choice(s) => PVal::Ch(s.clone()),
                    Param::Bool(b) => PVal::B(*b),
                    Param::Text(s) => PVal::T(s.clone()),
                    Param::Raw(_) => unreachable!(),
                };
                (pd.name, v)
            })
            .collect();
        let pix_mix = match self.get("mix") {
            Some(Param::Num(tr)) => tr.expr.as_ref().and_then(|x| match x.comps.first() {
                Some(Some(Ok(e))) if e.uses_pixel => Some(PixExpr(x.comp_src(0).unwrap_or_default().to_string(), e.clone())),
                _ => None,
            }),
            _ => None,
        };
        Some(EffectAt { kind: d.name, vals, pix_mix })
    }
}

/// A mask at one time.
#[derive(Clone, Debug, PartialEq)]
pub struct MaskAt {
    /// Closed outlines in layer px.
    pub polys: Vec<Vec<Vec2>>,
    pub feather: f32,
    pub opacity: f32,
    pub invert: bool,
    pub mode: MaskMode,
}

impl Mask {
    pub fn at(&self, t: f32, px: f32) -> MaskAt {
        let shape = self.shape.at(t);
        let bx = self.shape.box_size_at(t);
        let pos = self.position.eval(t);
        let anc = self.anchor.eval(t);
        let s = self.scale.eval(t);
        let (sn, cs) = self.rotation.eval(t).to_radians().sin_cos();
        let map = |p: Vec2| {
            let x = (p[0] - anc[0] * bx[0]) * s;
            let y = (p[1] - anc[1] * bx[1]) * s;
            [(pos[0] + x * cs - y * sn) * px, (pos[1] + x * sn + y * cs) * px]
        };
        let polys = crate::shape::outline(&shape).into_iter().map(|p| p.into_iter().map(map).collect()).collect();
        MaskAt { polys, feather: self.feather.eval(t).max(0.0) * px, opacity: self.opacity.eval(t).clamp(0.0, 1.0), invert: self.invert, mode: self.mode }
    }
}

// ---------------------------------------------------------------------------
// pixels

/// Premultiplied RGBA in 0..1, with the layer's content rect (layer px 0..size) in it.
#[derive(Clone)]
pub struct Img {
    pub w: usize,
    pub h: usize,
    pub px: Vec<[f32; 4]>,
    /// Texture px of layer px (0, 0).
    pub origin: Vec2,
    /// Layer size in px.
    pub size: Vec2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeMode {
    /// The layer's own default (transparent; clamp on adjustment layers).
    Default,
    Transparent,
    Clamp,
    Wrap,
    Mirror,
}

#[inline]
fn fold(i: i64, lo: i64, hi: i64, m: EdgeMode) -> i64 {
    let w = (hi - lo).max(1);
    match m {
        EdgeMode::Wrap => lo + (i - lo).rem_euclid(w),
        EdgeMode::Mirror => {
            let r = (i - lo).rem_euclid(2 * w);
            lo + if r >= w { 2 * w - 1 - r } else { r }
        }
        _ => i.clamp(lo, hi - 1),
    }
}

impl Img {
    pub fn from_level(l: &crate::raster::Level, origin: Vec2, size: Vec2) -> Img {
        let px = l.data.chunks_exact(4).map(|p| [p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0, p[3] as f32 / 255.0]).collect();
        Img { w: l.w as usize, h: l.h as usize, px, origin, size }
    }
    pub fn from_straight(img: &image::RgbaImage, origin: Vec2, size: Vec2) -> Img {
        let px = img
            .pixels()
            .map(|p| {
                let a = p[3] as f32 / 255.0;
                [p[0] as f32 / 255.0 * a, p[1] as f32 / 255.0 * a, p[2] as f32 / 255.0 * a, a]
            })
            .collect();
        Img { w: img.width() as usize, h: img.height() as usize, px, origin, size }
    }
    pub fn to_straight(&self) -> image::RgbaImage {
        let mut out = image::RgbaImage::new(self.w as u32, self.h as u32);
        out.as_mut().par_chunks_mut(4).zip(self.px.par_iter()).for_each(|(o, p)| {
            let a = p[3].clamp(0.0, 1.0);
            if a > 1e-6 {
                for k in 0..3 {
                    o[k] = (p[k] / a * 255.0).round().clamp(0.0, 255.0) as u8;
                }
            } else {
                o[0] = 0;
                o[1] = 0;
                o[2] = 0;
            }
            o[3] = (a * 255.0).round() as u8;
        });
        out
    }
    /// Grow by `p` transparent px on every side.
    pub fn pad(&mut self, p: usize) {
        if p == 0 {
            return;
        }
        let (nw, nh) = (self.w + 2 * p, self.h + 2 * p);
        let mut v = vec![[0.0; 4]; nw * nh];
        for y in 0..self.h {
            v[(y + p) * nw + p..(y + p) * nw + p + self.w].copy_from_slice(&self.px[y * self.w..(y + 1) * self.w]);
        }
        self.px = v;
        self.w = nw;
        self.h = nh;
        self.origin = [self.origin[0] + p as f32, self.origin[1] + p as f32];
    }
    /// The content rect in whole texture px: x0, y0, x1, y1.
    fn content(&self) -> (i64, i64, i64, i64) {
        let x0 = self.origin[0].round() as i64;
        let y0 = self.origin[1].round() as i64;
        let x1 = (self.origin[0] + self.size[0]).round() as i64;
        let y1 = (self.origin[1] + self.size[1]).round() as i64;
        (x0.max(0), y0.max(0), x1.min(self.w as i64).max(x0 + 1), y1.min(self.h as i64).max(y0 + 1))
    }
}

/// Reads an Img with an edge mode.
struct Src<'a> {
    img: &'a Img,
    mode: EdgeMode,
    rect: (i64, i64, i64, i64),
}
impl<'a> Src<'a> {
    fn new(img: &'a Img, mode: EdgeMode) -> Src<'a> {
        Src { img, mode, rect: img.content() }
    }
    #[inline]
    fn get(&self, x: i64, y: i64) -> [f32; 4] {
        let (x, y) = if self.mode == EdgeMode::Transparent {
            if x < 0 || y < 0 || x >= self.img.w as i64 || y >= self.img.h as i64 {
                return [0.0; 4];
            }
            (x, y)
        } else {
            (fold(x, self.rect.0, self.rect.2, self.mode), fold(y, self.rect.1, self.rect.3, self.mode))
        };
        self.img.px[y as usize * self.img.w + x as usize]
    }
    /// Bilinear at a texture position (pixel centres at +0.5).
    #[inline]
    fn sample(&self, x: f32, y: f32) -> [f32; 4] {
        let (x, y) = (x - 0.5, y - 0.5);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let (xi, yi) = (x0 as i64, y0 as i64);
        let a = self.get(xi, yi);
        let b = self.get(xi + 1, yi);
        let c = self.get(xi, yi + 1);
        let d = self.get(xi + 1, yi + 1);
        let mut o = [0.0; 4];
        for k in 0..4 {
            let top = a[k] + (b[k] - a[k]) * fx;
            let bot = c[k] + (d[k] - c[k]) * fx;
            o[k] = top + (bot - top) * fy;
        }
        o
    }
}

/// Build the output image row-parallel from a per-pixel function.
fn map_px(img: &Img, f: impl Fn(usize, usize, [f32; 4]) -> [f32; 4] + Sync) -> Vec<[f32; 4]> {
    let w = img.w;
    let mut out = vec![[0.0f32; 4]; img.px.len()];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (x, o) in row.iter_mut().enumerate() {
            *o = f(x, y, img.px[y * w + x]);
        }
    });
    out
}

/// Apply f to straight color (0..1) where there is alpha.
fn map_color(img: &Img, f: impl Fn(usize, usize, [f32; 3], f32) -> [f32; 4] + Sync) -> Vec<[f32; 4]> {
    map_px(img, |x, y, p| {
        let a = p[3];
        if a <= 1e-6 {
            return p;
        }
        let c = [p[0] / a, p[1] / a, p[2] / a];
        let r = f(x, y, c, a);
        let ra = r[3].clamp(0.0, 1.0);
        [r[0].clamp(0.0, 1.0) * ra, r[1].clamp(0.0, 1.0) * ra, r[2].clamp(0.0, 1.0) * ra, ra]
    })
}

#[inline]
fn luma(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

// ---- blurs

/// Box sizes for a 3-pass box approximation of a gaussian (Kutskir).
fn boxes(sigma: f32) -> [usize; 3] {
    let n = 3.0;
    let w_ideal = (12.0 * sigma * sigma / n + 1.0).sqrt();
    let mut wl = w_ideal.floor() as i64;
    if wl % 2 == 0 {
        wl -= 1;
    }
    let wu = wl + 2;
    let m_ideal = (12.0 * sigma * sigma - n * (wl * wl) as f32 - 4.0 * n * wl as f32 - 3.0 * n) / (-4.0 * wl as f32 - 4.0);
    let m = m_ideal.round() as i64;
    let mut out = [0usize; 3];
    for (i, o) in out.iter_mut().enumerate() {
        *o = (if (i as i64) < m { wl } else { wu }).max(1) as usize;
    }
    out
}

/// One box pass of half-width r along x (horizontal) or y.
fn box_pass(img: &Img, src: &[[f32; 4]], r: usize, horizontal: bool, mode: EdgeMode) -> Vec<[f32; 4]> {
    let (w, h) = (img.w, img.h);
    let tmp = Img { w, h, px: src.to_vec(), origin: img.origin, size: img.size };
    let s = Src::new(&tmp, mode);
    let r = r as i64;
    let norm = 1.0 / (2 * r + 1) as f32;
    let mut out = vec![[0.0f32; 4]; w * h];
    if horizontal {
        out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            let y = y as i64;
            let mut acc = [0.0f32; 4];
            for x in -r - 1..r {
                let p = s.get(x, y);
                for k in 0..4 {
                    acc[k] += p[k];
                }
            }
            for x in 0..w as i64 {
                let add = s.get(x + r, y);
                let sub = s.get(x - r - 1, y);
                for k in 0..4 {
                    acc[k] += add[k] - sub[k];
                    row[x as usize][k] = acc[k] * norm;
                }
            }
        });
    } else {
        // columns, in parallel bands
        let cols: Vec<Vec<[f32; 4]>> = (0..w)
            .into_par_iter()
            .map(|x| {
                let x = x as i64;
                let mut col = vec![[0.0f32; 4]; h];
                let mut acc = [0.0f32; 4];
                for y in -r - 1..r {
                    let p = s.get(x, y);
                    for k in 0..4 {
                        acc[k] += p[k];
                    }
                }
                for y in 0..h as i64 {
                    let add = s.get(x, y + r);
                    let sub = s.get(x, y - r - 1);
                    for k in 0..4 {
                        acc[k] += add[k] - sub[k];
                        col[y as usize][k] = acc[k] * norm;
                    }
                }
                col
            })
            .collect();
        out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            for x in 0..w {
                row[x] = cols[x][y];
            }
        });
    }
    out
}

/// Exact separable gaussian (small sigma).
fn gauss_pass(img: &Img, src: &[[f32; 4]], sigma: f32, horizontal: bool, mode: EdgeMode) -> Vec<[f32; 4]> {
    let r = (sigma * 3.0).ceil() as i64;
    let mut k: Vec<f32> = (-r..=r).map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp()).collect();
    let s: f32 = k.iter().sum();
    k.iter_mut().for_each(|v| *v /= s);
    let tmp = Img { w: img.w, h: img.h, px: src.to_vec(), origin: img.origin, size: img.size };
    let sr = Src::new(&tmp, mode);
    let w = img.w;
    let mut out = vec![[0.0f32; 4]; img.w * img.h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (x, o) in row.iter_mut().enumerate() {
            let mut acc = [0.0f32; 4];
            for (j, kv) in k.iter().enumerate() {
                let d = j as i64 - r;
                let p = if horizontal { sr.get(x as i64 + d, y as i64) } else { sr.get(x as i64, y as i64 + d) };
                for c in 0..4 {
                    acc[c] += p[c] * kv;
                }
            }
            *o = acc;
        }
    });
    out
}

/// Gaussian blur of premultiplied pixels.
pub fn blur_px(img: &Img, sigma: f32, mode: EdgeMode) -> Vec<[f32; 4]> {
    if sigma < 0.05 {
        return img.px.clone();
    }
    if sigma < 2.5 {
        let a = gauss_pass(img, &img.px, sigma, true, mode);
        return gauss_pass(img, &a, sigma, false, mode);
    }
    let b = boxes(sigma);
    let mut cur = img.px.clone();
    for horizontal in [true, false] {
        for &bw in &b {
            cur = box_pass(img, &cur, (bw - 1) / 2, horizontal, mode);
        }
    }
    cur
}

/// Average of `n` samples at positions f(k) for k in 0..n.
fn smear(img: &Img, mode: EdgeMode, n: usize, pos: impl Fn(f32, f32, usize) -> (f32, f32) + Sync) -> Vec<[f32; 4]> {
    let s = Src::new(img, mode);
    let inv = 1.0 / n as f32;
    map_px(img, |x, y, _| {
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        let mut acc = [0.0f32; 4];
        for k in 0..n {
            let (sx, sy) = pos(px, py, k);
            let p = s.sample(sx, sy);
            for c in 0..4 {
                acc[c] += p[c];
            }
        }
        acc.map(|v| v * inv)
    })
}

fn steps_for(e: &EffectAt, reach: f32) -> usize {
    let s = e.n("steps").round();
    if s >= 1.0 {
        (s as usize).min(256)
    } else {
        ((reach / 1.5).ceil() as usize).clamp(3, 64)
    }
}

// ---- curves

/// Monotone cubic through the points (Fritsch–Carlson), as a 1024-entry table.
fn curve_lut(pts: &[Vec2]) -> Vec<f32> {
    let mut p: Vec<Vec2> = pts.to_vec();
    p.sort_by(|a, b| a[0].total_cmp(&b[0]));
    p.dedup_by(|a, b| (a[0] - b[0]).abs() < 1e-6);
    if p.is_empty() {
        return (0..1024).map(|i| i as f32 / 1023.0).collect();
    }
    if p.len() == 1 {
        return vec![p[0][1]; 1024];
    }
    let n = p.len();
    let d: Vec<f32> = p.windows(2).map(|w| (w[1][1] - w[0][1]) / (w[1][0] - w[0][0]).max(1e-6)).collect();
    let mut m = vec![0.0f32; n];
    m[0] = d[0];
    m[n - 1] = d[n - 2];
    for i in 1..n - 1 {
        m[i] = if d[i - 1] * d[i] <= 0.0 { 0.0 } else { (d[i - 1] + d[i]) / 2.0 };
    }
    for i in 0..n - 1 {
        if d[i].abs() < 1e-9 {
            m[i] = 0.0;
            m[i + 1] = 0.0;
        } else {
            let (a, b) = (m[i] / d[i], m[i + 1] / d[i]);
            let s = a * a + b * b;
            if s > 9.0 {
                let tau = 3.0 / s.sqrt();
                m[i] = tau * a * d[i];
                m[i + 1] = tau * b * d[i];
            }
        }
    }
    (0..1024)
        .map(|k| {
            let x = k as f32 / 1023.0;
            if x <= p[0][0] {
                return p[0][1];
            }
            if x >= p[n - 1][0] {
                return p[n - 1][1];
            }
            let i = p.windows(2).position(|w| x <= w[1][0]).unwrap_or(n - 2);
            let h = p[i + 1][0] - p[i][0];
            let t = (x - p[i][0]) / h;
            let (t2, t3) = (t * t, t * t * t);
            let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
            let h10 = t3 - 2.0 * t2 + t;
            let h01 = -2.0 * t3 + 3.0 * t2;
            let h11 = t3 - t2;
            h00 * p[i][1] + h10 * h * m[i] + h01 * p[i + 1][1] + h11 * h * m[i + 1]
        })
        .collect()
}

fn channel_mask(ch: &str) -> [bool; 4] {
    match ch {
        "r" => [true, false, false, false],
        "g" => [false, true, false, false],
        "b" => [false, false, true, false],
        "a" => [false, false, false, true],
        _ => [true, true, true, false],
    }
}

// ---- color

fn rgb_to_hsl(c: [f32; 3]) -> [f32; 3] {
    let mx = c[0].max(c[1]).max(c[2]);
    let mn = c[0].min(c[1]).min(c[2]);
    let l = (mx + mn) / 2.0;
    if mx - mn < 1e-6 {
        return [0.0, 0.0, l];
    }
    let d = mx - mn;
    let s = if l > 0.5 { d / (2.0 - mx - mn) } else { d / (mx + mn) };
    let h = if mx == c[0] {
        (c[1] - c[2]) / d + if c[1] < c[2] { 6.0 } else { 0.0 }
    } else if mx == c[1] {
        (c[2] - c[0]) / d + 2.0
    } else {
        (c[0] - c[1]) / d + 4.0
    };
    [h / 6.0, s, l]
}
fn hsl_to_rgb(h: [f32; 3]) -> [f32; 3] {
    let (hh, s, l) = (h[0], h[1], h[2]);
    if s <= 1e-6 {
        return [l, l, l];
    }
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let f = |mut t: f32| {
        t = t.rem_euclid(1.0);
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    [f(hh + 1.0 / 3.0), f(hh), f(hh - 1.0 / 3.0)]
}

const BAYER4: [[f32; 4]; 4] = [[0.0, 8.0, 2.0, 10.0], [12.0, 4.0, 14.0, 6.0], [3.0, 11.0, 1.0, 9.0], [15.0, 7.0, 13.0, 5.0]];

/// Effect context: the time and expression scope for pixel expressions.
pub struct FxCtx {
    pub t: f32,
    /// What `edge: default` means here.
    pub default_edge: EdgeMode,
    /// Layer px per texture px is 1; output px per canvas px on adjustment layers.
    pub px: f32,
}

/// How far an effect can spread the layer, px (so the texture grows to fit).
pub fn reach(e: &EffectAt) -> f32 {
    match e.kind {
        "blur" => e.n("radius").abs() * 3.0,
        "bloom" => e.n("radius").abs() * 3.0,
        "directional_blur" => e.n("length").abs() / 2.0 + 1.0,
        "displace" => e.n("amp").abs(),
        "chromatic" => ["r", "g", "b"].iter().map(|c| e.v(c)[0].abs().max(e.v(c)[1].abs())).fold(0.0, f32::max),
        "morph" => e.n("radius").max(0.0),
        "glitch" => e.n("amount").abs() + e.n("split").abs(),
        _ => 0.0,
    }
}

/// Grow the radial/spin blurs' reach from the layer size.
fn reach_sized(e: &EffectAt, size: Vec2) -> f32 {
    let diag = (size[0] * size[0] + size[1] * size[1]).sqrt();
    match e.kind {
        "radial_blur" => e.n("amount").abs() * diag,
        "spin_blur" => (e.n("angle").abs().to_radians() / 2.0).min(std::f32::consts::PI) * diag * 0.5,
        _ => reach(e),
    }
}

/// Run one effect over `img` in place.
pub fn apply(img: &mut Img, e: &EffectAt, cx: &FxCtx) {
    let mix = e.n("mix").clamp(0.0, 1.0);
    if mix <= 0.0 && e.pix_mix.is_none() {
        return;
    }
    let mut mode = e.edge();
    if mode == EdgeMode::Default {
        mode = cx.default_edge;
    }
    let out = run(img, e, mode, cx);
    let Some(mut out) = out else { return };
    if mode != EdgeMode::Transparent {
        // folded sampling only fills the content rect
        let (x0, y0, x1, y1) = img.content();
        let w = img.w;
        out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            for (x, o) in row.iter_mut().enumerate() {
                if (x as i64) < x0 || (x as i64) >= x1 || (y as i64) < y0 || (y as i64) >= y1 {
                    *o = [0.0; 4];
                }
            }
        });
    }
    if let Some(PixExpr(_, ex)) = &e.pix_mix {
        let base = crate::expr::vars_at(cx.t);
        let (w, o, size) = (img.w, img.origin, img.size);
        out.par_chunks_mut(w).zip(img.px.par_chunks(w)).enumerate().for_each(|(y, (orow, irow))| {
            for (x, (o_, i)) in orow.iter_mut().zip(irow).enumerate() {
                let m = ex.eval(&pixel_vars(&base, x, y, o, size, cx.px, *i));
                let m = if m.is_finite() { (m as f32).clamp(0.0, 1.0) } else { 0.0 };
                for k in 0..4 {
                    o_[k] = i[k] + (o_[k] - i[k]) * m;
                }
            }
        });
    } else if mix < 1.0 {
        out.par_iter_mut().zip(img.px.par_iter()).for_each(|(o, i)| {
            for k in 0..4 {
                o[k] = i[k] + (o[k] - i[k]) * mix;
            }
        });
    }
    img.px = out;
}

fn run(img: &Img, e: &EffectAt, mode: EdgeMode, cx: &FxCtx) -> Option<Vec<[f32; 4]>> {
    let size = img.size;
    let o = img.origin;
    let center = |e: &EffectAt| {
        let c = e.v("center");
        [o[0] + c[0] * size[0], o[1] + c[1] * size[1]]
    };
    Some(match e.kind {
        "blur" => blur_px(img, e.n("radius").abs(), mode),
        "directional_blur" => {
            let len = e.n("length");
            let (s, c) = e.n("angle").to_radians().sin_cos();
            let n = steps_for(e, len.abs());
            smear(img, mode, n, |x, y, k| {
                let f = if n > 1 { k as f32 / (n - 1) as f32 - 0.5 } else { 0.0 };
                (x - c * len * f, y - s * len * f)
            })
        }
        "radial_blur" => {
            let p = center(e);
            let amt = e.n("amount");
            let diag = (size[0] * size[0] + size[1] * size[1]).sqrt();
            let n = steps_for(e, amt.abs() * diag * 0.5);
            // kit.py radial_zoom_blur: zoom about the center by 1 + amount*k/(n-1), averaged
            smear(img, mode, n, |x, y, k| {
                let s = 1.0 + amt * if n > 1 { k as f32 / (n - 1) as f32 } else { 0.0 };
                (p[0] + (x - p[0]) / s, p[1] + (y - p[1]) / s)
            })
        }
        "spin_blur" => {
            let p = center(e);
            let ang = e.n("angle").to_radians();
            let diag = (size[0] * size[0] + size[1] * size[1]).sqrt();
            let n = steps_for(e, ang.abs() * diag * 0.5);
            smear(img, mode, n, |x, y, k| {
                let a = ang * if n > 1 { k as f32 / (n - 1) as f32 - 0.5 } else { 0.0 };
                let (s, c) = a.sin_cos();
                let (dx, dy) = (x - p[0], y - p[1]);
                (p[0] + dx * c + dy * s, p[1] - dx * s + dy * c)
            })
        }
        "chromatic" => {
            let s = Src::new(img, mode);
            let offs = [e.v("r"), e.v("g"), e.v("b")];
            let radial = e.ch("mode") == "radial";
            let p = center(e);
            let half = ((size[0] * size[0] + size[1] * size[1]).sqrt() / 2.0).max(1.0);
            map_px(img, |x, y, _| {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let mut out = [0.0f32; 4];
                let mut alpha = 0.0f32;
                for (c, off) in offs.iter().enumerate() {
                    let (dx, dy) = if radial {
                        // outward from the center, `x` px at the corner
                        let (rx, ry) = (px - p[0], py - p[1]);
                        (rx / half * off[0], ry / half * off[0])
                    } else {
                        (off[0], off[1])
                    };
                    let q = s.sample(px - dx, py - dy);
                    out[c] = q[c];
                    alpha = alpha.max(q[3]);
                }
                out[3] = alpha;
                for c in 0..3 {
                    out[c] = out[c].min(alpha);
                }
                out
            })
        }
        "displace" => {
            let s = Src::new(img, mode);
            let amp = e.n("amp");
            let sc = e.n("scale").abs().max(0.5);
            let z = (cx.t * e.n("speed")) as f64 + e.n("seed") as f64 * 13.7;
            let oct = e.n("octaves").round().clamp(1.0, 8.0) as u32;
            map_px(img, |x, y, _| {
                let (lx, ly) = ((x as f32 - o[0]) as f64 / sc as f64, (y as f32 - o[1]) as f64 / sc as f64);
                let dx = crate::expr::fbm3(lx, ly, z, oct) as f32 * amp;
                let dy = crate::expr::fbm3(lx + 31.4, ly - 17.9, z + 5.3, oct) as f32 * amp;
                s.sample(x as f32 + 0.5 + dx, y as f32 + 0.5 + dy)
            })
        }
        "hue_shift" => {
            let dh = e.n("hue") / 360.0;
            let sat = e.n("saturation");
            let lt = e.n("lightness");
            map_color(img, |_, _, c, a| {
                let mut h = rgb_to_hsl(c);
                h[0] += dh;
                h[1] = (h[1] * sat).clamp(0.0, 1.0);
                h[2] = (h[2] + lt).clamp(0.0, 1.0);
                let r = hsl_to_rgb(h);
                [r[0], r[1], r[2], a]
            })
        }
        "posterize" => {
            let n = (e.n("levels").round().max(2.0)) - 1.0;
            map_color(img, |_, _, c, a| {
                let q = c.map(|v| (v * n).round() / n);
                [q[0], q[1], q[2], a]
            })
        }
        "dither" => {
            let cell = e.n("px").max(1.0);
            let keep = e.n("keep");
            let levels = e.n("levels").round().max(2.0) - 1.0;
            let alpha_mode = e.ch("mode") != "color";
            map_px(img, |x, y, p| {
                // cells counted from the layer's own (0, 0), like PIL on the cutout
                let cx_ = (((x as f32 - o[0]).floor() / cell).floor() as i64).rem_euclid(4) as usize;
                let cy_ = (((y as f32 - o[1]).floor() / cell).floor() as i64).rem_euclid(4) as usize;
                let thr = BAYER4[cy_][cx_] / 16.0;
                if alpha_mode {
                    if thr < keep {
                        p
                    } else {
                        [0.0; 4]
                    }
                } else {
                    let a = p[3];
                    if a <= 1e-6 {
                        return p;
                    }
                    let t = thr + 1.0 / 32.0 - 0.5;
                    let q = [0, 1, 2].map(|k| ((p[k] / a * levels + t).round() / levels).clamp(0.0, 1.0) * a);
                    [q[0], q[1], q[2], a]
                }
            })
        }
        "pixelate" => {
            let b = e.n("size").round().max(1.0) as i64;
            let (w, h) = (img.w as i64, img.h as i64);
            let (ox, oy) = (o[0].round() as i64, o[1].round() as i64);
            let s = Src::new(img, mode);
            map_px(img, |x, y, _| {
                let bx = (x as i64 - ox).div_euclid(b) * b + ox;
                let by = (y as i64 - oy).div_euclid(b) * b + oy;
                let mut acc = [0.0f32; 4];
                let mut n = 0.0;
                for yy in by.max(0)..(by + b).min(h) {
                    for xx in bx.max(0)..(bx + b).min(w) {
                        let p = s.get(xx, yy);
                        for k in 0..4 {
                            acc[k] += p[k];
                        }
                        n += 1.0;
                    }
                }
                if n > 0.0 {
                    acc.map(|v| v / n)
                } else {
                    [0.0; 4]
                }
            })
        }
        "threshold" => {
            let lv = e.n("level");
            let soft = e.n("softness").max(1e-4);
            let (lo, hi) = (e.c("low"), e.c("high"));
            map_color(img, |_, _, c, a| {
                let k = ((luma(c) - lv) / soft + 0.5).clamp(0.0, 1.0);
                let k = if e.n("softness") <= 0.0 { if luma(c) >= lv { 1.0 } else { 0.0 } } else { k };
                let m = |i: usize| lo[i] + (hi[i] - lo[i]) * k;
                [m(0), m(1), m(2), a * (lo[3] + (hi[3] - lo[3]) * k)]
            })
        }
        "invert" => {
            let m = channel_mask(e.ch("channel"));
            map_color(img, |_, _, c, a| {
                let mut r = [c[0], c[1], c[2], a];
                for k in 0..4 {
                    if m[k] {
                        r[k] = 1.0 - r[k];
                    }
                }
                r
            })
        }
        "levels" => {
            let (ib, iw, g, ob, ow) = (e.n("in_black"), e.n("in_white"), e.n("gamma").max(0.01), e.n("out_black"), e.n("out_white"));
            let m = channel_mask(e.ch("channel"));
            let f = |v: f32| {
                let x = ((v - ib) / (iw - ib).max(1e-4)).clamp(0.0, 1.0).powf(1.0 / g);
                ob + (ow - ob) * x
            };
            map_color(img, |_, _, c, a| {
                let mut r = [c[0], c[1], c[2], a];
                for k in 0..4 {
                    if m[k] {
                        r[k] = f(r[k]);
                    }
                }
                r
            })
        }
        "curves" => {
            let lut = curve_lut(&e.points("points"));
            let m = channel_mask(e.ch("channel"));
            let f = |v: f32| lut[(v.clamp(0.0, 1.0) * 1023.0).round() as usize];
            map_color(img, |_, _, c, a| {
                let mut r = [c[0], c[1], c[2], a];
                for k in 0..4 {
                    if m[k] {
                        r[k] = f(r[k]);
                    }
                }
                r
            })
        }
        "gradient_map" => {
            let st = e.stops("stops");
            map_color(img, |_, _, c, a| {
                let g = eval_stops(&st, luma(c).clamp(0.0, 1.0));
                [g[0], g[1], g[2], a * g[3]]
            })
        }
        "bloom" => {
            let th = e.n("threshold").clamp(0.0, 0.999);
            let gain = e.n("intensity");
            let bright = Img {
                px: img.px.par_iter().map(|p| [(p[0] - th * p[3]).max(0.0) / (1.0 - th), (p[1] - th * p[3]).max(0.0) / (1.0 - th), (p[2] - th * p[3]).max(0.0) / (1.0 - th), 0.0]).collect(),
                ..img.clone()
            };
            let bl = blur_px(&bright, e.n("radius").abs(), EdgeMode::Transparent);
            img.px
                .par_iter()
                .zip(bl.par_iter())
                .map(|(p, b)| {
                    let mut r = [p[0] + b[0] * gain, p[1] + b[1] * gain, p[2] + b[2] * gain, p[3]];
                    let m = r[0].max(r[1]).max(r[2]);
                    r[3] = r[3].max(m).min(1.0);
                    for k in 0..3 {
                        r[k] = r[k].min(r[3]);
                    }
                    r
                })
                .collect()
        }
        "noise" => {
            let amt = e.n("amount");
            let cell = e.n("size").max(1.0);
            let speed = e.n("speed");
            let frame = if speed > 0.0 { (cx.t * speed).floor() as i64 } else { 0 };
            let seed = crate::raster::pcg((frame as u32).wrapping_mul(7919) ^ (e.n("seed") as u32).wrapping_mul(104729));
            let mono = e.b("mono");
            map_px(img, |x, y, p| {
                if p[3] <= 0.0 {
                    return p;
                }
                let gx = ((x as f32 - o[0]) / cell).floor() as i64 as u32;
                let gy = ((y as f32 - o[1]) / cell).floor() as i64 as u32;
                let mut r = p;
                for k in 0..3 {
                    let s = if mono { seed } else { seed.wrapping_add(k as u32 * 977) };
                    let n = crate::raster::gauss(gx, gy, s) * amt;
                    r[k] = (p[k] + n * p[3]).clamp(0.0, p[3]);
                }
                r
            })
        }
        "vignette" => {
            let (v, wx, wy, pw, sc, lo, hi) = (e.n("amount"), e.n("wx"), e.n("wy"), e.n("power"), e.n("scale"), e.n("min"), e.n("max"));
            let lin = e.ch("coords") == "linspace";
            let col = e.c("color");
            map_px(img, |x, y, p| {
                let (xx, yy) = if lin {
                    ((x as f32 - o[0]) / (size[0] - 1.0).max(1.0) * 2.0 - 1.0, (y as f32 - o[1]) / (size[1] - 1.0).max(1.0) * 2.0 - 1.0)
                } else {
                    ((x as f32 + 0.5 - o[0]) / size[0].max(1.0) * 2.0 - 1.0, (y as f32 + 0.5 - o[1]) / size[1].max(1.0) * 2.0 - 1.0)
                };
                let r = if pw == 2.0 { wx * xx * xx + wy * yy * yy } else { wx * xx.abs().powf(pw) + wy * yy.abs().powf(pw) };
                let f = (sc * (1.0 - v * r)).clamp(lo, hi.max(lo));
                let a = p[3];
                let m = |k: usize| (col[k] * a + (p[k] - col[k] * a) * f).clamp(0.0, a);
                [m(0), m(1), m(2), a]
            })
        }
        "color_key" => {
            let key = e.c("color");
            let tol = e.n("tolerance");
            let soft = e.n("softness").max(1e-4);
            let (dil, bl) = (e.n("dilate"), e.n("blur"));
            if dil.abs() < 0.5 && bl < 0.05 {
                return Some(map_color(img, |_, _, c, a| {
                    let d = (((c[0] - key[0]).powi(2) + (c[1] - key[1]).powi(2) + (c[2] - key[2]).powi(2)) / 3.0).sqrt();
                    let k = ((d - tol) / soft).clamp(0.0, 1.0);
                    [c[0], c[1], c[2], a * k]
                }));
            }
            // the key as its own matte: 1 keeps, 0 keys out (transparent pixels count as keyed)
            let (w, h) = (img.w, img.h);
            let mut m: Vec<f32> = img
                .px
                .iter()
                .map(|p| {
                    if p[3] <= 1e-6 {
                        return 0.0;
                    }
                    let c = [p[0] / p[3], p[1] / p[3], p[2] / p[3]];
                    let d = (((c[0] - key[0]).powi(2) + (c[1] - key[1]).powi(2) + (c[2] - key[2]).powi(2)) / 3.0).sqrt();
                    ((d - tol) / soft).clamp(0.0, 1.0)
                })
                .collect();
            let r = dil.abs().round() as i64;
            if r > 0 {
                // a round min (grow the hole) or max filter, separable-ish: rows then columns of a disc
                let grow = dil > 0.0;
                let pick = |a: f32, b: f32| if grow { a.min(b) } else { a.max(b) };
                let src = m.clone();
                let offs: Vec<(i64, i64)> = (-r..=r).flat_map(|dy| (-r..=r).map(move |dx| (dx, dy))).filter(|(dx, dy)| dx * dx + dy * dy <= r * r).collect();
                use rayon::prelude::*;
                m.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
                    for (x, v) in row.iter_mut().enumerate() {
                        let mut acc = src[y * w + x];
                        for (dx, dy) in &offs {
                            let (xx, yy) = (x as i64 + dx, y as i64 + dy);
                            let s = if xx < 0 || yy < 0 || xx >= w as i64 || yy >= h as i64 { 0.0 } else { src[yy as usize * w + xx as usize] };
                            acc = pick(acc, s);
                        }
                        *v = acc;
                    }
                });
            }
            if bl >= 0.05 {
                crate::raster::blur(&mut m, w, h, bl);
            }
            img.px
                .iter()
                .zip(m)
                .map(|(p, k)| {
                    let k = k.clamp(0.0, 1.0);
                    [p[0] * k, p[1] * k, p[2] * k, p[3] * k]
                })
                .collect()
        }
        "luma_key" => {
            let th = e.n("threshold");
            let soft = e.n("softness").max(1e-4);
            let inv = e.b("invert");
            map_color(img, |_, _, c, a| {
                let l = luma(c);
                let mut k = ((l - th) / soft).clamp(0.0, 1.0);
                if inv {
                    k = ((th - l) / soft).clamp(0.0, 1.0);
                }
                [c[0], c[1], c[2], a * k]
            })
        }
        "fill" => {
            let col = e.c("color");
            map_color(img, |_, _, _, a| [col[0], col[1], col[2], a * col[3]])
        }
        "scanlines" => {
            let per = e.n("period").max(2.0);
            let depth = e.n("depth");
            map_px(img, |_, y, p| {
                let r = (y as f32 - o[1]).rem_euclid(per);
                let k = if r >= per / 2.0 { 1.0 } else { 1.0 - depth };
                [p[0] * k, p[1] * k, p[2] * k, p[3]]
            })
        }
        "morph" => {
            let r = e.n("radius").round() as i64;
            if r == 0 {
                return None;
            }
            let grow = r > 0;
            let r = r.abs();
            let s = Src::new(img, mode);
            let pass = |src: &Src, horizontal: bool| -> Vec<[f32; 4]> {
                map_px(src.img, |x, y, _| {
                    let mut acc = if grow { [0.0f32; 4] } else { [1.0f32; 4] };
                    for d in -r..=r {
                        let p = if horizontal { src.get(x as i64 + d, y as i64) } else { src.get(x as i64, y as i64 + d) };
                        for k in 0..4 {
                            acc[k] = if grow { acc[k].max(p[k]) } else { acc[k].min(p[k]) };
                        }
                    }
                    acc
                })
            };
            let a = Img { px: pass(&s, true), ..img.clone() };
            let sa = Src::new(&a, mode);
            let mut out = pass(&sa, false);
            for p in &mut out {
                for k in 0..3 {
                    p[k] = p[k].min(p[3]);
                }
            }
            out
        }
        "glitch" => {
            let amount = e.n("amount");
            let n = e.n("slices").round().clamp(0.0, 256.0) as usize;
            let tall = e.n("height").max(2.0);
            let inv = e.n("invert");
            let split = e.n("split");
            let seed = e.n("seed") as f64;
            let r = |k: usize, j: f64| crate::expr::rand(&[seed, k as f64, j]) as f32;
            // (y0, y1, shift, invert) in texture px, later slices win
            let slices: Vec<(f32, f32, f32, bool)> = (0..n)
                .map(|k| {
                    let y0 = o[1] + r(k, 1.0) * size[1];
                    let h = 4.0 + r(k, 2.0) * (tall - 4.0);
                    (y0, y0 + h, (r(k, 3.0) * 2.0 - 1.0) * amount, r(k, 4.0) < inv)
                })
                .collect();
            let s = Src::new(img, mode);
            map_px(img, |x, y, _| {
                let fy = y as f32 + 0.5;
                let (mut dx, mut flip) = (0.0, false);
                for sl in &slices {
                    if fy >= sl.0 && fy < sl.1 {
                        dx = sl.2;
                        flip = sl.3;
                    }
                }
                let px = x as f32 + 0.5 - dx;
                let rr = s.sample(px - split, fy);
                let gg = s.sample(px, fy);
                let bb = s.sample(px + split, fy);
                let a = rr[3].max(gg[3]).max(bb[3]);
                let mut p = [rr[0].min(a), gg[1].min(a), bb[2].min(a), a];
                if flip {
                    for k in 0..3 {
                        p[k] = a - p[k];
                    }
                }
                p
            })
        }
        "shader" => {
            let code = match crate::shader::source(e.t("code"), |p| SHADER_ROOT.with(|r| r.borrow().join(p))) {
                Ok(c) => c,
                Err(er) => {
                    SHADER_ERR.with(|x| *x.borrow_mut() = Some(format!("{er:#}")));
                    return None;
                }
            };
            let ps: Vec<f32> = (0..16).map(|i| e.n(&format!("p{i}"))).collect();
            let cs: Vec<[f32; 4]> = (0..4).map(|i| e.c(&format!("c{i}"))).collect();
            let lt = cx.t - crate::expr::scope().layer_in;
            let u = crate::shader::Uniforms::new([img.w as u32, img.h as u32], cx.t, lt, &ps, &cs);
            match crate::shader::run(&code, [img.w as u32, img.h as u32], &u, Some(&img.to_straight())) {
                Ok(out) => Img::from_straight(&out, img.origin, img.size).px,
                Err(er) => {
                    SHADER_ERR.with(|x| *x.borrow_mut() = Some(format!("{er:#}")));
                    return None;
                }
            }
        }
        "expr" => {
            let parse = |n: &str| crate::expr::Expr::parse(e.t(n)).ok();
            let ex = [parse("r"), parse("g"), parse("b"), parse("a")];
            let base = crate::expr::vars_at(cx.t);
            let s = Src::new(img, mode);
            struct PxSampler<'a> {
                s: &'a Src<'a>,
                o: Vec2,
            }
            impl crate::expr::Sampler for PxSampler<'_> {
                fn sample(&self, c: usize, x: f64, y: f64) -> f64 {
                    let p = self.s.sample(x as f32 + self.o[0], y as f32 + self.o[1]);
                    if c == 3 {
                        p[3] as f64
                    } else if p[3] > 1e-6 {
                        (p[c] / p[3]) as f64
                    } else {
                        0.0
                    }
                }
            }
            let sm = PxSampler { s: &s, o };
            map_px(img, |x, y, p| {
                let v = pixel_vars(&base, x, y, o, size, cx.px, p);
                let a = p[3];
                let c = if a > 1e-6 { [p[0] / a, p[1] / a, p[2] / a] } else { [0.0; 3] };
                let cur = [c[0], c[1], c[2], a];
                let mut out = cur;
                for k in 0..4 {
                    if let Some(ex) = &ex[k] {
                        let r = ex.eval_with(&v, &sm);
                        if r.is_finite() {
                            out[k] = (r as f32).clamp(0.0, 1.0);
                        }
                    }
                }
                [out[0] * out[3], out[1] * out[3], out[2] * out[3], out[3]]
            })
        }
        _ => return None,
    })
}

/// Coverage (0..1 per texture px) of the masks, combined in order.
pub fn mask_coverage(masks: &[MaskAt], w: usize, h: usize, origin: Vec2) -> Vec<f32> {
    let mut cov: Vec<f32> = vec![0.0; w * h];
    for (n, m) in masks.iter().enumerate() {
        let mut one = vec![0.0f32; w * h];
        if let Some(mut tm) = tiny_skia::Mask::new(w as u32, h as u32) {
            let mut pb = tiny_skia::PathBuilder::new();
            for poly in &m.polys {
                let Some(f) = poly.first() else { continue };
                pb.move_to(f[0] + origin[0], f[1] + origin[1]);
                for q in &poly[1..] {
                    pb.line_to(q[0] + origin[0], q[1] + origin[1]);
                }
                pb.close();
            }
            if let Some(path) = pb.finish() {
                tm.fill_path(&path, tiny_skia::FillRule::Winding, true, tiny_skia::Transform::identity());
                for (o, &v) in one.iter_mut().zip(tm.data()) {
                    *o = v as f32 / 255.0;
                }
            }
        }
        if m.feather > 0.05 {
            crate::raster::blur(&mut one, w, h, m.feather);
        }
        // opacity is how strongly the shape counts: an inverted mask at 0
        // cuts nothing (shows the whole layer), at 1 a full hole
        for v in &mut one {
            *v *= m.opacity;
            if m.invert {
                *v = 1.0 - *v;
            }
        }
        if n == 0 {
            cov = match m.mode {
                MaskMode::Subtract => one.iter().map(|v| 1.0 - v).collect(),
                _ => one,
            };
            continue;
        }
        for (c, v) in cov.iter_mut().zip(one) {
            *c = match m.mode {
                MaskMode::Add => (*c + v - *c * v).min(1.0),
                MaskMode::Subtract => *c * (1.0 - v),
                MaskMode::Intersect => *c * v,
            };
        }
    }
    cov
}

/// Multiply the image by a coverage.
pub fn apply_coverage(img: &mut Img, cov: &[f32]) {
    img.px.par_iter_mut().zip(cov.par_iter()).for_each(|(p, &c)| {
        let c = c.clamp(0.0, 1.0);
        for k in 0..4 {
            p[k] *= c;
        }
    });
}

/// A track matte resolved for one frame: the matte layer's picture and a map
/// from this layer's texture px to the matte's texture px.
pub struct MatteSample {
    /// The matte picture's texture key (for cache keys).
    pub key: String,
    pub level: Arc<crate::raster::Tex>,
    pub map: crate::plan::Homog,
    pub mode: MatteMode,
    pub opacity: f32,
}

/// Multiply by the track matte.
pub fn apply_matte(img: &mut Img, m: &MatteSample) {
    let l = &m.level.levels[0];
    let mi = Img::from_level(l, [0.0, 0.0], [l.w as f32, l.h as f32]);
    let s = Src::new(&mi, EdgeMode::Transparent);
    let w = img.w;
    let inverted = matches!(m.mode, MatteMode::AlphaInverted | MatteMode::LumaInverted);
    let luma_mode = matches!(m.mode, MatteMode::Luma | MatteMode::LumaInverted);
    img.px.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (x, p) in row.iter_mut().enumerate() {
            let q = m.map.apply([x as f32 + 0.5, y as f32 + 0.5]);
            let v = match q {
                Some(q) => {
                    let sp = s.sample(q[0], q[1]);
                    if luma_mode {
                        0.2126 * sp[0] + 0.7152 * sp[1] + 0.0722 * sp[2]
                    } else {
                        sp[3]
                    }
                }
                None => 0.0,
            } * m.opacity;
            let k = if inverted { 1.0 - v } else { v }.clamp(0.0, 1.0);
            for c in 0..4 {
                p[c] *= k;
            }
        }
    });
}

/// Run a stack (effects, then masks, then the matte) over an image. Pads the
/// image first so spreading effects have room.
pub fn process(mut img: Img, fx: &[EffectAt], masks: &[MaskAt], matte: Option<&MatteSample>, cx: &FxCtx) -> Img {
    let grow: f32 = fx
        .iter()
        .filter(|e| {
            let m = e.edge();
            m == EdgeMode::Transparent || (m == EdgeMode::Default && cx.default_edge == EdgeMode::Transparent)
        })
        .map(|e| reach_sized(e, img.size))
        .sum();
    let pad = grow.ceil().min(2000.0) as usize;
    img.pad(pad);
    let pre = img.origin;
    for e in fx {
        apply(&mut img, e, cx);
    }
    if !masks.is_empty() {
        let cov = mask_coverage(masks, img.w, img.h, pre);
        apply_coverage(&mut img, &cov);
    }
    if let Some(m) = matte {
        // the matte maps from the unpadded texture
        let shift = crate::plan::Homog::from_affine(&crate::plan::Affine::translate(-(pad as f32), -(pad as f32)));
        let mm = MatteSample { key: m.key.clone(), level: m.level.clone(), map: m.map.then_after(&shift), mode: m.mode, opacity: m.opacity };
        apply_matte(&mut img, &mm);
    }
    img
}

/// As `process`, for a whole frame: the result keeps the input's size.
pub fn process_frame(img: Img, fx: &[EffectAt], masks: &[MaskAt], cx: &FxCtx) -> Img {
    let (w, h) = (img.w, img.h);
    let out = process(img, fx, masks, None, cx);
    let pad = out.origin[0].round() as usize;
    if pad == 0 {
        return out;
    }
    let mut px = vec![[0.0f32; 4]; w * h];
    for y in 0..h {
        px[y * w..(y + 1) * w].copy_from_slice(&out.px[(y + pad) * out.w + pad..(y + pad) * out.w + pad + w]);
    }
    Img { w, h, px, origin: [0.0, 0.0], size: [w as f32, h as f32] }
}

// ---------------------------------------------------------------------------
// validation (cutout check)

fn expr_problems(id: &str, what: &str, tr_errs: Vec<(String, crate::expr::ExprError)>, out: &mut Vec<String>) {
    for (src, e) in tr_errs {
        out.push(format!("{id}: {what}: bad expression: {}", e.marked(&src)));
    }
}

/// Expression errors in a number or point track.
pub fn track_errors<T: Clone>(tr: &Track<T>) -> Vec<(String, crate::expr::ExprError)> {
    tr.expr.as_ref().map(|e| e.errors()).unwrap_or_default()
}

/// Problems with a layer's effects, masks, matte, repeater and expressions.
/// Every layer's checks, plus the scene's `post` effects.
pub fn check_scene(scene: &crate::scene::Scene) -> (Vec<String>, Vec<String>) {
    let (mut errs, mut warns) = (vec![], vec![]);
    for l in &scene.layers {
        let (e, w) = check_layer(scene, l);
        errs.extend(e);
        warns.extend(w);
    }
    check_effects("post", &scene.post, &mut errs, &mut warns);
    (errs, warns)
}

pub fn check_layer(scene: &crate::scene::Scene, l: &crate::scene::Layer) -> (Vec<String>, Vec<String>) {
    let (mut errs, mut warns) = (vec![], vec![]);
    let id = &l.id;
    check_effects(id, &l.effects, &mut errs, &mut warns);
    // parents: must exist, no loops
    if let Some(p) = &l.parent {
        if scene.layer(p).is_none() {
            errs.push(format!("{id}: parent layer \"{p}\" not found"));
        } else {
            let mut seen = vec![id.as_str()];
            let mut cur = Some(p.as_str());
            while let Some(c) = cur {
                if seen.contains(&c) {
                    errs.push(format!("{id}: parent loop {} -> {c}", seen.join(" -> ")));
                    break;
                }
                seen.push(c);
                cur = scene.layer(c).and_then(|x| x.parent.as_deref());
            }
        }
    }
    (errs, warns).merge(check_layer_rest(scene, l))
}

trait Merge {
    fn merge(self, o: (Vec<String>, Vec<String>)) -> (Vec<String>, Vec<String>);
}
impl Merge for (Vec<String>, Vec<String>) {
    fn merge(mut self, o: (Vec<String>, Vec<String>)) -> (Vec<String>, Vec<String>) {
        self.0.extend(o.0);
        self.1.extend(o.1);
        self
    }
}

fn check_effects(id: &str, effects: &[Effect], errs: &mut Vec<String>, warns: &mut Vec<String>) {
    for (k, e) in effects.iter().enumerate() {
        let Some(d) = e.def() else {
            errs.push(format!("{id}: effect {} has unknown type \"{}\" (types: {})", k + 1, e.kind, EFFECTS.iter().map(|d| d.name).collect::<Vec<_>>().join(" ")));
            continue;
        };
        for (name, p) in &e.params {
            match (d.param(name), p) {
                (None, _) => warns.push(format!("{id}: {} has no parameter \"{name}\" (it has: {})", e.kind, d.all_params().map(|p| p.name).collect::<Vec<_>>().join(" "))),
                (Some(pd), Param::Raw(v)) => {
                    let want = match pd.kind {
                        PKind::Num => "a number, keys or an expression".to_string(),
                        PKind::Vec2 => "[x, y], keys or expressions".into(),
                        PKind::Color => "[r, g, b, a]".into(),
                        PKind::Stops => "[[pos, [r, g, b, a]], ...]".into(),
                        PKind::Points => "[[x, y], ...]".into(),
                        PKind::Choice(o) => format!("one of {}", o.join(" ")),
                        PKind::Bool => "true or false".into(),
                        PKind::Text => "an expression string".into(),
                    };
                    errs.push(format!("{id}: {}.{name} = {v} should be {want}", e.kind));
                }
                (Some(_), Param::Num(tr)) => expr_problems(id, &format!("{}.{name}", e.kind), track_errors(tr), errs),
                (Some(_), Param::Vec2(tr)) => expr_problems(id, &format!("{}.{name}", e.kind), track_errors(tr), errs),
                (Some(_), Param::Text(s)) if e.kind == "expr" => {
                    if let Err(er) = crate::expr::Expr::parse(s) {
                        errs.push(format!("{id}: {}.{name}: bad expression: {}", e.kind, er.marked(s)));
                    }
                }
                (Some(_), Param::Stops(s)) if s.is_empty() => errs.push(format!("{id}: {}.{name} has no stops", e.kind)),
                _ => {}
            }
        }
    }
}

/// Shader code problems (a .wgsl path resolves against `root`).
pub fn check_shaders(root: &std::path::Path, scene: &crate::scene::Scene) -> Vec<String> {
    let mut out = vec![];
    let mut any = false;
    let mut one = |what: String, code: &str, out: &mut Vec<String>| {
        any = true;
        match crate::shader::source(code, |p| root.join(p)) {
            Ok(src) => {
                if let Err(e) = crate::shader::check(&src) {
                    out.push(format!("{what}: shader: {e}"));
                }
            }
            Err(e) => out.push(format!("{what}: {e:#}")),
        }
    };
    let effects = |id: &str, fx: &[Effect]| fx.iter().filter(|e| e.kind == "shader").filter_map(|e| match e.get("code") { Some(Param::Text(c)) => Some((id.to_string(), c.clone())), _ => None }).collect::<Vec<_>>();
    for l in &scene.layers {
        if let crate::scene::LayerKind::Shader(s) = &l.kind {
            one(l.id.clone(), &s.code, &mut out);
        }
        for (id, c) in effects(&l.id, &l.effects) {
            one(id, &c, &mut out);
        }
    }
    for (id, c) in effects("post", &scene.post) {
        one(id, &c, &mut out);
    }
    if any {
        if let Err(e) = crate::shader::available() {
            out.push(format!("shaders can't run here: {e:#}"));
        }
    }
    out
}

fn check_layer_rest(scene: &crate::scene::Scene, l: &crate::scene::Layer) -> (Vec<String>, Vec<String>) {
    let (mut errs, mut warns) = (vec![], vec![]);
    let id = &l.id;
    for (k, m) in l.mask.iter().enumerate() {
        let n = m.shape.points.len();
        if m.shape.path.uses_points() && n < 3 {
            errs.push(format!("{id}: mask {} is a {} with {n} points (a mask needs an area)", k + 1, m.shape.path.label()));
        }
        if !m.shape.path.uses_points() && (m.shape.size.eval(0.0)[0] <= 0.0 || m.shape.size.eval(0.0)[1] <= 0.0) {
            errs.push(format!("{id}: mask {} needs a size", k + 1));
        }
        for (what, e) in [("position", track_errors(&m.position)), ("anchor", track_errors(&m.anchor))] {
            expr_problems(id, &format!("mask {} {what}", k + 1), e, &mut errs);
        }
        for (what, e) in [("scale", track_errors(&m.scale)), ("rotation", track_errors(&m.rotation)), ("feather", track_errors(&m.feather)), ("opacity", track_errors(&m.opacity))] {
            expr_problems(id, &format!("mask {} {what}", k + 1), e, &mut errs);
        }
    }
    if let Some(mt) = &l.matte {
        match scene.layer(&mt.layer) {
            None => errs.push(format!("{id}: matte layer \"{}\" not found", mt.layer)),
            Some(m) if m.id == *id => errs.push(format!("{id}: a layer can't be its own matte")),
            Some(m) if matches!(m.kind, crate::scene::LayerKind::Comp(_) | crate::scene::LayerKind::Adjustment(_) | crate::scene::LayerKind::Captions(_)) => {
                errs.push(format!("{id}: matte layer \"{}\" is a {} layer (use an image, video, solid, text or shape)", m.id, m.type_name()))
            }
            _ => {}
        }
        // cycles: a -> b -> ... -> a
        let mut seen = vec![id.clone()];
        let mut cur = mt.layer.clone();
        while let Some(m) = scene.layer(&cur) {
            if seen.contains(&m.id) {
                errs.push(format!("{id}: matte cycle {} -> {}", seen.join(" -> "), m.id));
                break;
            }
            seen.push(m.id.clone());
            match &m.matte {
                Some(n) => cur = n.layer.clone(),
                None => break,
            }
        }
    }
    if let Some(r) = &l.repeat {
        expr_problems(id, "repeat count", track_errors(&r.count), &mut errs);
        let o = &r.offset;
        expr_problems(id, "repeat offset position", track_errors(&o.position), &mut errs);
        for (what, tr) in [("rotation", &o.rotation), ("scale", &o.scale), ("opacity", &o.opacity), ("time", &o.time)] {
            expr_problems(id, &format!("repeat offset {what}"), track_errors(tr), &mut errs);
        }
        if r.count.keys.iter().any(|k| k.v > 5000.0) {
            warns.push(format!("{id}: repeat count above 5000 is slow"));
        }
    }
    if matches!(l.kind, crate::scene::LayerKind::Adjustment(_)) && l.effects.is_empty() {
        warns.push(format!("{id}: adjustment layer has no effects"));
    }
    if l.sampling == Sampling::Nearest && l.effects.iter().any(|e| e.kind == "blur") {
        warns.push(format!("{id}: nearest sampling on a blurred layer"));
    }
    // expressions in the transform and the rest of the layer's tracks
    let tr = &l.transform;
    for (what, e) in [("position", track_errors(&tr.position)), ("anchor", track_errors(&tr.anchor))] {
        expr_problems(id, what, e, &mut errs);
    }
    if let Some(xy) = &tr.scale_xy {
        expr_problems(id, "scale", track_errors(xy), &mut errs);
    }
    for (what, t) in [("scale", &tr.scale), ("rotation", &tr.rotation), ("opacity", &tr.opacity), ("z", &tr.z), ("yaw", &tr.yaw), ("pitch", &tr.pitch)] {
        expr_problems(id, what, track_errors(t), &mut errs);
    }
    if let Some(g) = &l.grade {
        for (what, t) in [("brightness", &g.brightness), ("contrast", &g.contrast), ("saturation", &g.saturation), ("tint", &g.tint)] {
            expr_problems(id, &format!("grade {what}"), track_errors(t), &mut errs);
        }
    }
    if let Some(s) = &l.shadow {
        for (what, t) in [("dx", &s.dx), ("dy", &s.dy), ("alpha", &s.alpha)] {
            expr_problems(id, &format!("shadow {what}"), track_errors(t), &mut errs);
        }
    }
    if let Some(g) = &l.glow {
        expr_problems(id, "glow alpha", track_errors(&g.alpha), &mut errs);
    }
    match &l.kind {
        crate::scene::LayerKind::Text(s) => {
            for txt in std::iter::once(s.text.as_str()).chain(s.lines.iter().map(|l| l.text.as_str())) {
                for (src, e) in crate::expr::text_errors(txt) {
                    // a brace that isn't meant as a placeholder is fine; flag only things that look like maths
                    if src.chars().any(|c| "()+-*/^".contains(c)) {
                        errs.push(format!("{id}: text placeholder {{{src}}}: {}", e.marked(&src)));
                    }
                }
            }
            for (what, t) in [("value", s.value.as_ref()), ("reveal", s.reveal.as_ref())] {
                if let Some(t) = t {
                    expr_problems(id, what, track_errors(t), &mut errs);
                }
            }
        }
        crate::scene::LayerKind::Shape(s) => {
            for (k, p) in s.points.iter().enumerate() {
                expr_problems(id, &format!("point {}", k + 1), track_errors(p), &mut errs);
            }
            expr_problems(id, "trim", track_errors(&s.trim), &mut errs);
        }
        _ => {}
    }
    (errs, warns)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn effect_serde_round_trip() {
        let e: Effect = serde_json::from_str(r#"{"type":"blur","radius":[{"t":0,"v":0},{"t":1,"v":10}],"mix":"0.5 + 0*t","edge":"clamp"}"#).unwrap();
        assert_eq!(e.kind, "blur");
        let at = e.at(0.5, 1.0).unwrap();
        assert_eq!(at.n("radius"), 5.0);
        assert_eq!(at.n("mix"), 0.5);
        assert_eq!(at.ch("edge"), "clamp");
        let back: Effect = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
        assert_eq!(back, e);
        let u: Effect = serde_json::from_str(r#"{"type":"nope","x":1}"#).unwrap();
        assert!(u.at(0.0, 1.0).is_none());
        let m: Masks = serde_json::from_str(r#"{"shape":{"path":"ellipse","size":[10,10]},"feather":2}"#).unwrap();
        assert_eq!(m.len(), 1);
        assert_eq!(serde_json::to_value(&m).unwrap()["feather"], 2.0);
    }
    #[test]
    fn blur_keeps_energy_and_curves_are_monotone() {
        let mut img = Img { w: 41, h: 41, px: vec![[0.0; 4]; 41 * 41], origin: [0.0, 0.0], size: [41.0, 41.0] };
        img.px[20 * 41 + 20] = [1.0, 1.0, 1.0, 1.0];
        let b = blur_px(&img, 4.0, EdgeMode::Transparent);
        let s: f32 = b.iter().map(|p| p[3]).sum();
        assert!((s - 1.0).abs() < 1e-3, "{s}");
        let lut = curve_lut(&[[0.0, 0.0], [0.3, 0.6], [1.0, 1.0]]);
        assert!(lut.windows(2).all(|w| w[1] >= w[0] - 1e-6));
        assert!((lut[0]).abs() < 1e-6 && (lut[1023] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn noop_effects() {
        let at = |j: &str, t: f32| serde_json::from_str::<Effect>(j).unwrap().at(t, 1.0).unwrap();
        let flash = r#"{"type":"radial_blur","amount":"0.1*step(1, t)*(1 - step(1.2, t))"}"#;
        assert!(at(flash, 0.5).is_noop());
        assert!(!at(flash, 1.1).is_noop());
        let split = r#"{"type":"chromatic","r":["8*step(1, t)", 0],"b":["-8*step(1, t)", 0]}"#;
        assert!(at(split, 0.5).is_noop());
        assert!(!at(split, 1.5).is_noop());
        assert!(at(r#"{"type":"invert","mix":0}"#, 0.0).is_noop());
        assert!(!at(r#"{"type":"invert"}"#, 0.0).is_noop());
        assert!(!at(r#"{"type":"blur"}"#, 0.0).is_noop());
    }
}

thread_local! {
    /// Where shader effects resolve .wgsl paths (the project root of the scene being planned).
    pub static SHADER_ROOT: std::cell::RefCell<std::path::PathBuf> = std::cell::RefCell::new(std::path::PathBuf::from("."));
    /// The last shader effect failure (reported by the planner).
    pub static SHADER_ERR: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}
