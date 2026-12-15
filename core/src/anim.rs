//! Keyframes, easing and track evaluation.
//!
//! A key's `ease` shapes the motion *leaving* that key, up to the next one.
//! `smooth` and `back` are the kit's own `ease()` and `back()` from kit.py, so
//! ported Python scenes move the same way.

use serde::{Deserialize, Serialize};

pub type Vec2 = [f32; 2];

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Ease {
    #[default]
    Linear,
    /// Jump to the next key's value when we reach it.
    Hold,
    /// CSS ease-in (0.42, 0, 1, 1)
    In,
    /// CSS ease-out (0, 0, 0.58, 1)
    Out,
    /// CSS ease-in-out (0.42, 0, 0.58, 1)
    InOut,
    /// kit.py `ease()`: smoothstep t*t*(3-2t)
    Smooth,
    /// kit.py `back()`: overshoots then settles (c = 1.7)
    Back,
    /// Cubic bezier handles (x1, y1, x2, y2), like CSS cubic-bezier(). y may leave 0..1 to overshoot.
    Bezier([f32; 4]),
    /// kit.py back(t, c) with your own overshoot: `{"back": 2.5}`.
    BackC(f32),
    /// Springs past the target and rings down (easeOutElastic).
    Elastic,
    /// Drops onto the target and bounces (easeOutBounce).
    Bounce,
    /// `{"steps": n}`: n equal jumps (stop-motion, ticking counters).
    Steps(u32),
    /// kit.py ease_in/ease_out/ease_in_out_cubic and the expo pair.
    InCubic,
    OutCubic,
    InOutCubic,
    InExpo,
    OutExpo,
}

/// The names eases go by in JSON (unit variants).
const EASE_NAMES: [(&str, Ease); 14] = [
    ("linear", Ease::Linear),
    ("hold", Ease::Hold),
    ("in", Ease::In),
    ("out", Ease::Out),
    ("inout", Ease::InOut),
    ("smooth", Ease::Smooth),
    ("back", Ease::Back),
    ("elastic", Ease::Elastic),
    ("bounce", Ease::Bounce),
    ("in_cubic", Ease::InCubic),
    ("out_cubic", Ease::OutCubic),
    ("inout_cubic", Ease::InOutCubic),
    ("in_expo", Ease::InExpo),
    ("out_expo", Ease::OutExpo),
];

impl Serialize for Ease {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        if let Some((n, _)) = EASE_NAMES.iter().find(|(_, e)| e == self) {
            return s.serialize_str(n);
        }
        let mut m = s.serialize_map(Some(1))?;
        match self {
            Ease::Bezier(h) => m.serialize_entry("bezier", h)?,
            Ease::BackC(c) => m.serialize_entry("back", c)?,
            Ease::Steps(n) => m.serialize_entry("steps", n)?,
            _ => unreachable!(),
        }
        m.end()
    }
}

impl<'de> Deserialize<'de> for Ease {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Ease, D::Error> {
        use serde::de::Error;
        let v = serde_json::Value::deserialize(d)?;
        match &v {
            serde_json::Value::String(s) => EASE_NAMES
                .iter()
                .find(|(n, _)| n == s || n.replace('_', "") == s.replace(['_', '-'], ""))
                .map(|x| x.1)
                .ok_or_else(|| D::Error::custom(format!("unknown ease \"{s}\" (eases: {}, {{\"bezier\": [x1, y1, x2, y2]}}, {{\"back\": c}}, {{\"steps\": n}})", EASE_NAMES.map(|e| e.0).join(" ")))),
            serde_json::Value::Object(m) if m.len() == 1 => {
                let (k, x) = m.iter().next().unwrap();
                match k.as_str() {
                    "bezier" | "cubic_bezier" => serde_json::from_value::<[f32; 4]>(x.clone()).map(Ease::Bezier).map_err(D::Error::custom),
                    "back" => serde_json::from_value::<f32>(x.clone()).map(Ease::BackC).map_err(D::Error::custom),
                    "steps" => serde_json::from_value::<u32>(x.clone()).map(|n| Ease::Steps(n.max(1))).map_err(D::Error::custom),
                    _ => Err(D::Error::custom(format!("unknown ease {{\"{k}\": ...}}"))),
                }
            }
            _ => Err(D::Error::custom("an ease is a name or {\"bezier\": [...]}, {\"back\": c}, {\"steps\": n}")),
        }
    }
}

/// kit.py back(): overshoot by c, then settle.
pub fn back(p: f32, c: f32) -> f32 {
    1.0 + (c + 1.0) * (p - 1.0).powi(3) + c * (p - 1.0).powi(2)
}
/// easeOutElastic (Penner).
pub fn elastic(p: f32) -> f32 {
    if p <= 0.0 {
        return 0.0;
    }
    if p >= 1.0 {
        return 1.0;
    }
    let c4 = std::f32::consts::TAU / 3.0;
    2f32.powf(-10.0 * p) * ((p * 10.0 - 0.75) * c4).sin() + 1.0
}
/// easeOutBounce (Penner).
pub fn bounce(p: f32) -> f32 {
    let (n1, d1) = (7.5625, 2.75);
    if p < 1.0 / d1 {
        n1 * p * p
    } else if p < 2.0 / d1 {
        let p = p - 1.5 / d1;
        n1 * p * p + 0.75
    } else if p < 2.5 / d1 {
        let p = p - 2.25 / d1;
        n1 * p * p + 0.9375
    } else {
        let p = p - 2.625 / d1;
        n1 * p * p + 0.984375
    }
}
/// Named polynomial eases shared with expressions (`in3`, `out3`, `inout3`).
pub fn ease_fn(name: &str, p: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    match name {
        "in3" => p * p * p,
        "out3" => 1.0 - (1.0 - p).powi(3),
        _ => {
            if p < 0.5 {
                4.0 * p * p * p
            } else {
                1.0 - (-2.0 * p + 2.0).powi(3) / 2.0
            }
        }
    }
}

impl Ease {
    pub const NAMED: [Ease; 14] = [
        Ease::Linear,
        Ease::Hold,
        Ease::In,
        Ease::Out,
        Ease::InOut,
        Ease::Smooth,
        Ease::Back,
        Ease::Elastic,
        Ease::Bounce,
        Ease::Steps(4),
        Ease::OutCubic,
        Ease::InOutCubic,
        Ease::OutExpo,
        Ease::InExpo,
    ];

    pub fn label(&self) -> &'static str {
        match self {
            Ease::Linear => "linear",
            Ease::Hold => "hold",
            Ease::In => "ease in",
            Ease::Out => "ease out",
            Ease::InOut => "ease in/out",
            Ease::Smooth => "smooth",
            Ease::Back => "back",
            Ease::Bezier(_) => "bezier",
            Ease::BackC(_) => "back (custom)",
            Ease::Elastic => "elastic",
            Ease::Bounce => "bounce",
            Ease::Steps(_) => "steps",
            Ease::InCubic => "in cubic",
            Ease::OutCubic => "out cubic",
            Ease::InOutCubic => "in/out cubic",
            Ease::InExpo => "in expo",
            Ease::OutExpo => "out expo",
        }
    }

    /// The equivalent bezier handles, for editing in the curve editor. None
    /// for eases a cubic can't draw (hold, elastic, bounce, steps).
    pub fn handles(&self) -> Option<[f32; 4]> {
        Some(match self {
            Ease::Linear => [1.0 / 3.0, 1.0 / 3.0, 2.0 / 3.0, 2.0 / 3.0],
            Ease::Hold | Ease::Elastic | Ease::Bounce | Ease::Steps(_) => return None,
            Ease::In => [0.42, 0.0, 1.0, 1.0],
            Ease::Out => [0.0, 0.0, 0.58, 1.0],
            Ease::InOut => [0.42, 0.0, 0.58, 1.0],
            // closest cubic to smoothstep
            Ease::Smooth => [1.0 / 3.0, 0.0, 2.0 / 3.0, 1.0],
            Ease::Back => [0.3, 1.6, 0.5, 1.0],
            Ease::BackC(c) => [0.3, 1.0 + c * 0.35, 0.5, 1.0],
            Ease::Bezier(h) => *h,
            Ease::InCubic => [0.32, 0.0, 0.67, 0.0],
            Ease::OutCubic => [0.33, 1.0, 0.68, 1.0],
            Ease::InOutCubic => [0.65, 0.0, 0.35, 1.0],
            Ease::InExpo => [0.7, 0.0, 0.84, 0.0],
            Ease::OutExpo => [0.16, 1.0, 0.3, 1.0],
        })
    }

    /// Map linear progress p in 0..1 to eased progress.
    pub fn apply(&self, p: f32) -> f32 {
        let p = p.clamp(0.0, 1.0);
        match self {
            Ease::Linear => p,
            Ease::Hold => {
                if p >= 1.0 {
                    1.0
                } else {
                    0.0
                }
            }
            Ease::In => bezier(0.42, 0.0, 1.0, 1.0, p),
            Ease::Out => bezier(0.0, 0.0, 0.58, 1.0, p),
            Ease::InOut => bezier(0.42, 0.0, 0.58, 1.0, p),
            Ease::Smooth => p * p * (3.0 - 2.0 * p),
            Ease::Back => back(p, 1.7),
            Ease::BackC(c) => back(p, *c),
            Ease::Bezier([x1, y1, x2, y2]) => bezier(*x1, *y1, *x2, *y2, p),
            Ease::Elastic => elastic(p),
            Ease::Bounce => bounce(p),
            Ease::Steps(n) => {
                let n = (*n).max(1) as f32;
                if p >= 1.0 {
                    1.0
                } else {
                    (p * n).floor() / n
                }
            }
            Ease::InCubic => ease_fn("in3", p),
            Ease::OutCubic => ease_fn("out3", p),
            Ease::InOutCubic => ease_fn("inout3", p),
            // kit.py ease_in_expo / ease_out_expo
            Ease::InExpo => {
                if p <= 0.0 {
                    0.0
                } else {
                    2f32.powf(10.0 * p - 10.0)
                }
            }
            Ease::OutExpo => {
                if p >= 1.0 {
                    1.0
                } else {
                    1.0 - 2f32.powf(-10.0 * p)
                }
            }
        }
    }
}

/// CSS-style cubic bezier from (0,0) to (1,1): solve x(s) = x for s, return y(s).
pub fn bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    let x1 = x1.clamp(0.0, 1.0);
    let x2 = x2.clamp(0.0, 1.0);
    let bx = |s: f32| 3.0 * (1.0 - s) * (1.0 - s) * s * x1 + 3.0 * (1.0 - s) * s * s * x2 + s * s * s;
    let by = |s: f32| 3.0 * (1.0 - s) * (1.0 - s) * s * y1 + 3.0 * (1.0 - s) * s * s * y2 + s * s * s;
    let dbx = |s: f32| 3.0 * (1.0 - s) * (1.0 - s) * x1 + 6.0 * (1.0 - s) * s * (x2 - x1) + 3.0 * s * s * (1.0 - x2);
    let mut s = x;
    for _ in 0..8 {
        let e = bx(s) - x;
        if e.abs() < 1e-6 {
            return by(s);
        }
        let d = dbx(s);
        if d.abs() < 1e-6 {
            break;
        }
        s = (s - e / d).clamp(0.0, 1.0);
    }
    // bisection fallback
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..30 {
        s = 0.5 * (lo + hi);
        if bx(s) < x {
            lo = s
        } else {
            hi = s
        }
    }
    by(s)
}

/// A value a track can hold, seen as numbered components (1 for a number,
/// 2 for a point) so expressions can drive each one.
pub trait TrackValue: Clone {
    fn comp(&self, i: usize) -> f32;
    fn set_comp(&mut self, i: usize, v: f32);
    /// The value with these components (an expression-only track's base).
    fn from_comps(c: &[f32]) -> Self;
    /// How many components (1 or 2).
    fn dims() -> usize {
        1
    }
}
impl TrackValue for f32 {
    fn comp(&self, _: usize) -> f32 {
        *self
    }
    fn set_comp(&mut self, _: usize, v: f32) {
        *self = v;
    }
    fn from_comps(c: &[f32]) -> f32 {
        c.first().copied().unwrap_or(0.0)
    }
}
impl TrackValue for Vec2 {
    fn comp(&self, i: usize) -> f32 {
        self[i.min(1)]
    }
    fn set_comp(&mut self, i: usize, v: f32) {
        self[i.min(1)] = v;
    }
    fn dims() -> usize {
        2
    }
    fn from_comps(c: &[f32]) -> Vec2 {
        match c {
            [] => [0.0, 0.0],
            [x] => [*x, *x],
            [x, y, ..] => [*x, *y],
        }
    }
}

/// Colors key per channel (an expression drives each of r, g, b, a: one
/// string for all, or a list of four).
impl TrackValue for [u8; 4] {
    fn comp(&self, i: usize) -> f32 {
        self[i.min(3)] as f32
    }
    fn set_comp(&mut self, i: usize, v: f32) {
        self[i.min(3)] = v.round().clamp(0.0, 255.0) as u8;
    }
    fn dims() -> usize {
        4
    }
    fn from_comps(c: &[f32]) -> [u8; 4] {
        let g = |i: usize| c.get(i).or(c.first()).copied().unwrap_or(0.0).round().clamp(0.0, 255.0) as u8;
        [g(0), g(1), g(2), if c.len() >= 4 { g(3) } else { 255 }]
    }
}
impl Lerp for [u8; 4] {
    fn lerp(a: [u8; 4], b: [u8; 4], t: f32) -> [u8; 4] {
        [0, 1, 2, 3].map(|k| (a[k] as f32 + (b[k] as f32 - a[k] as f32) * t).round().clamp(0.0, 255.0) as u8)
    }
}

pub trait Lerp: Copy + TrackValue {
    fn lerp(a: Self, b: Self, t: f32) -> Self;
}
impl Lerp for f32 {
    fn lerp(a: f32, b: f32, t: f32) -> f32 {
        a + (b - a) * t
    }
}
impl Lerp for Vec2 {
    fn lerp(a: Vec2, b: Vec2, t: f32) -> Vec2 {
        [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Key<T> {
    pub t: f32,
    pub v: T,
    #[serde(default, skip_serializing_if = "is_linear")]
    pub ease: Ease,
}
fn is_linear(e: &Ease) -> bool {
    *e == Ease::Linear
}

/// A keyframed value. In JSON a bare value (constant), a list of keys, an
/// expression (`"sin(t*3)*4"`, or `["540 + 200*t", 960]` per component), or
/// both: `{"keys": [...], "expr": "value + wiggle(4, 10)"}` (`value` is the
/// keyed value).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "TrackRepr<T>", into = "TrackRepr<T>")]
#[serde(bound(serialize = "T: Serialize + TrackValue", deserialize = "T: Deserialize<'de> + TrackValue"))]
pub struct Track<T: Clone> {
    pub keys: Vec<Key<T>>,
    /// Expressions over the keyed value, per component (see `expr`).
    pub expr: Option<std::sync::Arc<crate::expr::TrackExpr>>,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum KeysRepr<T> {
    Const(T),
    Keys(Vec<Key<T>>),
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum TrackRepr<T> {
    Const(T),
    /// true/false as 1/0 (a component's bool param put where a number goes).
    Bool(bool),
    Keys(Vec<Key<T>>),
    Expr(crate::expr::ExprSrc),
    Full { keys: KeysRepr<T>, expr: crate::expr::ExprSrc },
}

fn keys_of<T: Clone>(r: KeysRepr<T>) -> Vec<Key<T>> {
    match r {
        KeysRepr::Const(v) => vec![Key { t: 0.0, v, ease: Ease::Linear }],
        KeysRepr::Keys(mut keys) => {
            keys.sort_by(|a, b| a.t.total_cmp(&b.t));
            keys
        }
    }
}

/// The constant an expression-only track's numbers describe (`[540, "t"]` -> [540, 0]).
fn base_of<T: TrackValue>(src: &crate::expr::ExprSrc) -> T {
    use crate::expr::{ExprSrc, NumOrStr};
    match src {
        ExprSrc::One(_) => T::from_comps(&[0.0]),
        ExprSrc::Many(v) => T::from_comps(&v.iter().map(|c| if let NumOrStr::Num(x) = c { *x } else { 0.0 }).collect::<Vec<_>>()),
    }
}

impl<T: TrackValue> From<TrackRepr<T>> for Track<T> {
    fn from(r: TrackRepr<T>) -> Self {
        match r {
            TrackRepr::Const(v) => Track::constant(v),
            TrackRepr::Bool(b) => Track::constant(T::from_comps(&[if b { 1.0 } else { 0.0 }])),
            TrackRepr::Keys(keys) => Track { keys: keys_of(KeysRepr::Keys(keys)), expr: None },
            TrackRepr::Expr(src) => {
                let src = src.normalized();
                let v = base_of::<T>(&src);
                Track { keys: vec![Key { t: 0.0, v, ease: Ease::Linear }], expr: Some(std::sync::Arc::new(crate::expr::TrackExpr::new(src))) }
            }
            TrackRepr::Full { keys, expr } => Track { keys: keys_of(keys), expr: Some(std::sync::Arc::new(crate::expr::TrackExpr::new(expr))) },
        }
    }
}
impl<T: TrackValue> From<Track<T>> for TrackRepr<T> {
    fn from(t: Track<T>) -> Self {
        let lone = t.keys.len() == 1 && t.keys[0].t == 0.0;
        let Some(e) = &t.expr else {
            return if lone { TrackRepr::Const(t.keys[0].v.clone()) } else { TrackRepr::Keys(t.keys) };
        };
        use crate::expr::{ExprSrc, NumOrStr};
        // components without an expression take their number from the keys
        let src = match &e.src {
            ExprSrc::One(s) => ExprSrc::One(s.clone()),
            ExprSrc::Many(v) => ExprSrc::Many(v.iter().enumerate().map(|(i, c)| match c {
                NumOrStr::Num(_) => NumOrStr::Num(t.keys[0].v.comp(i)),
                s => s.clone(),
            }).collect()),
        };
        if lone && !e.uses_value() {
            TrackRepr::Expr(src)
        } else {
            let keys = if lone { KeysRepr::Const(t.keys[0].v.clone()) } else { KeysRepr::Keys(t.keys) };
            TrackRepr::Full { keys, expr: src }
        }
    }
}

impl<T: Clone> Track<T> {
    pub fn constant(v: T) -> Self {
        Track { keys: vec![Key { t: 0.0, v, ease: Ease::Linear }], expr: None }
    }
    pub fn from_keys(mut keys: Vec<Key<T>>) -> Self {
        keys.sort_by(|a, b| a.t.total_cmp(&b.t));
        Track { keys, expr: None }
    }
    /// Is any component driven by an expression?
    pub fn has_expr(&self) -> bool {
        self.expr.is_some()
    }
    /// A constant (no keys moving, no expression) equal to `v`?
    pub fn is_const(&self, v: &T) -> bool
    where
        T: PartialEq,
    {
        self.expr.is_none() && self.keys.iter().all(|k| k.v == *v)
    }
    /// Set (Some) or clear (None) the expression source.
    pub fn set_expr(&mut self, src: Option<crate::expr::ExprSrc>) {
        self.expr = src.map(|s| std::sync::Arc::new(crate::expr::TrackExpr::new(s)));
    }
    pub fn is_animated(&self) -> bool {
        self.keys.len() > 1
    }
    pub fn sort(&mut self) {
        self.keys.sort_by(|a, b| a.t.total_cmp(&b.t));
    }
    /// Index of a key within `eps` seconds of t.
    pub fn key_near(&self, t: f32, eps: f32) -> Option<usize> {
        self.keys.iter().position(|k| (k.t - t).abs() <= eps)
    }
}

impl<T: Lerp> Track<T> {
    /// The value at scene time t: the keys, then any expression on top
    /// (evaluated in the current `expr::scope()`).
    pub fn eval(&self, t: f32) -> T {
        let v = self.eval_keys(t);
        match &self.expr {
            None => v,
            Some(e) => {
                let mut out = v;
                for c in 0..T::dims() {
                    // one expression on a 2D value drives both components
                    let src = if e.comps.len() == 1 { 0 } else { c };
                    if let Some(x) = e.eval_comp(src, c, t, v.comp(c)) {
                        out.set_comp(c, x);
                    }
                }
                out
            }
        }
    }

    /// The keyed value alone (what `value` is in an expression).
    pub fn eval_keys(&self, t: f32) -> T {
        let k = &self.keys;
        if k.len() == 1 || t <= k[0].t {
            return k[0].v;
        }
        let last = k.len() - 1;
        if t >= k[last].t {
            return k[last].v;
        }
        // keys are few; a linear scan is fine
        let mut i = 0;
        while i + 1 < k.len() && k[i + 1].t <= t {
            i += 1;
        }
        let (a, b) = (&k[i], &k[i + 1]);
        let span = b.t - a.t;
        if span <= 1e-9 {
            return b.v;
        }
        let e = a.ease.apply((t - a.t) / span);
        T::lerp(a.v, b.v, e)
    }

    /// Set the value at time t: edit the key there if there is one, else
    /// (when the track is animated) add a key, else change the constant.
    pub fn set_at(&mut self, t: f32, v: T, eps: f32, ease: Ease) {
        if let Some(i) = self.key_near(t, eps) {
            self.keys[i].v = v;
        } else if self.is_animated() || self.keys.len() == 1 && self.keys[0].t != 0.0 {
            self.keys.push(Key { t, v, ease });
            self.sort();
        } else {
            self.keys[0].v = v;
        }
    }

    /// Always add (or overwrite) a key at t.
    pub fn add_key(&mut self, t: f32, v: T, eps: f32, ease: Ease) {
        if let Some(i) = self.key_near(t, eps) {
            self.keys[i].v = v;
        } else {
            self.keys.push(Key { t, v, ease });
            self.sort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn track_eval_and_serde() {
        let tr: Track<f32> = serde_json::from_str(r#"[{"t":0,"v":0},{"t":1,"v":10,"ease":"smooth"},{"t":2,"v":20}]"#).unwrap();
        assert_eq!(tr.eval(-1.0), 0.0);
        assert!((tr.eval(0.5) - 5.0).abs() < 1e-4);
        assert!((tr.eval(1.5) - 15.0).abs() < 1e-4);
        assert_eq!(tr.eval(3.0), 20.0);
        let c: Track<Vec2> = serde_json::from_str("[3, 4]").unwrap();
        assert_eq!(c.eval(9.0), [3.0, 4.0]);
        assert_eq!(serde_json::to_string(&c).unwrap(), "[3.0,4.0]");
        for (j, e) in [("\"elastic\"", Ease::Elastic), (r#"{"steps":4}"#, Ease::Steps(4)), (r#"{"back":2.5}"#, Ease::BackC(2.5)), ("\"out_expo\"", Ease::OutExpo)] {
            let got: Ease = serde_json::from_str(j).unwrap();
            assert_eq!(got, e);
            assert_eq!(serde_json::to_string(&e).unwrap(), j);
        }
        assert_eq!(Ease::Steps(4).apply(0.3), 0.25);
        assert!((Ease::Bounce.apply(1.0) - 1.0).abs() < 1e-5 && Ease::Elastic.apply(0.2) > 1.0);
        // expressions
        let e: Track<f32> = serde_json::from_str(r#""sin(t*3)*4""#).unwrap();
        assert!((e.eval(0.5) - (1.5f32).sin() * 4.0).abs() < 1e-5);
        assert_eq!(serde_json::to_string(&e).unwrap(), r#""sin(t*3)*4""#);
        let p: Track<Vec2> = serde_json::from_str(r#"["540 + 200*t", "960 - 0.5*980*t^2"]"#).unwrap();
        assert_eq!(p.eval(1.0), [740.0, 470.0]);
        let m: Track<Vec2> = serde_json::from_str(r#"[540, "t*10"]"#).unwrap();
        assert_eq!(m.eval(2.0), [540.0, 20.0]);
        assert_eq!(serde_json::to_string(&m).unwrap(), r#"[540.0,"t*10"]"#);
        let f: Track<f32> = serde_json::from_str(r#"{"keys":[{"t":0,"v":0},{"t":1,"v":10}],"expr":"value*2"}"#).unwrap();
        assert_eq!(f.eval(0.5), 10.0);
        let back: Track<f32> = serde_json::from_str(&serde_json::to_string(&f).unwrap()).unwrap();
        assert_eq!(back, f);
        let both: Track<Vec2> = serde_json::from_str(r#"{"keys":[1,2],"expr":"value + 1"}"#).unwrap();
        assert_eq!(both.eval(0.0), [2.0, 3.0]);
        let s: crate::scene::Transform = serde_json::from_str(r#"{"position":[0,0],"scale":"1 + t"}"#).unwrap();
        assert_eq!(s.scale.eval(1.0), 2.0);
        let b: Ease = serde_json::from_str(r#"{"bezier":[0.42,0,0.58,1]}"#).unwrap();
        assert!((b.apply(0.5) - Ease::InOut.apply(0.5)).abs() < 1e-4);
    }
}
