//! Keyframes, easing and track evaluation.
//!
//! A key's `ease` shapes the motion *leaving* that key, up to the next one.
//! `smooth` and `back` are the kit's own `ease()` and `back()` from kit.py, so
//! ported Python scenes move the same way.

use serde::{Deserialize, Serialize};

pub type Vec2 = [f32; 2];

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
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
}

impl Ease {
    pub const NAMED: [Ease; 7] = [Ease::Linear, Ease::Hold, Ease::In, Ease::Out, Ease::InOut, Ease::Smooth, Ease::Back];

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
        }
    }

    /// The equivalent bezier handles, for editing in the curve editor. None for hold.
    pub fn handles(&self) -> Option<[f32; 4]> {
        Some(match self {
            Ease::Linear => [1.0 / 3.0, 1.0 / 3.0, 2.0 / 3.0, 2.0 / 3.0],
            Ease::Hold => return None,
            Ease::In => [0.42, 0.0, 1.0, 1.0],
            Ease::Out => [0.0, 0.0, 0.58, 1.0],
            Ease::InOut => [0.42, 0.0, 0.58, 1.0],
            // closest cubic to smoothstep
            Ease::Smooth => [1.0 / 3.0, 0.0, 2.0 / 3.0, 1.0],
            Ease::Back => [0.3, 1.6, 0.5, 1.0],
            Ease::Bezier(h) => *h,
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
            Ease::Back => {
                let c = 1.7;
                1.0 + (c + 1.0) * (p - 1.0).powi(3) + c * (p - 1.0).powi(2)
            }
            Ease::Bezier([x1, y1, x2, y2]) => bezier(*x1, *y1, *x2, *y2, p),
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

pub trait Lerp: Copy {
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

/// A keyframed value. In JSON either a bare value (constant) or a list of keys.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "TrackRepr<T>", into = "TrackRepr<T>")]
#[serde(bound(serialize = "T: Serialize + Clone", deserialize = "T: Deserialize<'de> + Clone"))]
pub struct Track<T: Clone> {
    pub keys: Vec<Key<T>>,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum TrackRepr<T> {
    Const(T),
    Keys(Vec<Key<T>>),
}

impl<T: Clone> From<TrackRepr<T>> for Track<T> {
    fn from(r: TrackRepr<T>) -> Self {
        match r {
            TrackRepr::Const(v) => Track::constant(v),
            TrackRepr::Keys(mut keys) => {
                keys.sort_by(|a, b| a.t.total_cmp(&b.t));
                Track { keys }
            }
        }
    }
}
impl<T: Clone> From<Track<T>> for TrackRepr<T> {
    fn from(t: Track<T>) -> Self {
        if t.keys.len() == 1 && t.keys[0].t == 0.0 {
            TrackRepr::Const(t.keys[0].v.clone())
        } else {
            TrackRepr::Keys(t.keys)
        }
    }
}

impl<T: Clone> Track<T> {
    pub fn constant(v: T) -> Self {
        Track { keys: vec![Key { t: 0.0, v, ease: Ease::Linear }] }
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
    pub fn eval(&self, t: f32) -> T {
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
        let b: Ease = serde_json::from_str(r#"{"bezier":[0.42,0,0.58,1]}"#).unwrap();
        assert!((b.apply(0.5) - Ease::InOut.apply(0.5)).abs() < 1e-4);
    }
}
