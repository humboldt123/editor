//! Time-based layers: video (`baked`) playback speed, take cutting with a clip
//! list, picture holds, nested scenes (`comp`), and what shows past a layer's
//! edges. The time mapping here is public so the audio mix can follow the
//! same cuts as the picture.

use crate::anim::Track;
use crate::scene::{Layer, LayerKind};
use serde::{Deserialize, Serialize};

/// What a layer shows outside its own rectangle when a zoom or drop exposes
/// the canvas behind it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
    /// Nothing (the layer ends at its rectangle).
    #[default]
    Transparent,
    /// Smear the border pixels outward.
    Clamp,
    /// Mirror the picture beyond its border (cv2 BORDER_REFLECT).
    Reflect,
}
impl Edge {
    pub fn is_transparent(&self) -> bool {
        *self == Edge::Transparent
    }
}

/// One piece of a source, in source seconds: `[s, e]`, or `[s, e, lo, hi]`
/// when the picture should hold inside [lo, hi] (the voice keeps playing).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "Vec<f32>", into = "Vec<f32>")]
pub struct Clip {
    pub s: f32,
    pub e: f32,
    pub hold: Option<[f32; 2]>,
}
impl TryFrom<Vec<f32>> for Clip {
    type Error = String;
    fn try_from(v: Vec<f32>) -> Result<Clip, String> {
        match v.as_slice() {
            [s, e] => Ok(Clip { s: *s, e: *e, hold: None }),
            [s, e, lo, hi] => Ok(Clip { s: *s, e: *e, hold: Some([*lo, *hi]) }),
            _ => Err(format!("a clip is [start, end] or [start, end, hold_lo, hold_hi] in source seconds, got {v:?}")),
        }
    }
}
impl From<Clip> for Vec<f32> {
    fn from(c: Clip) -> Vec<f32> {
        match c.hold {
            Some([lo, hi]) => vec![c.s, c.e, lo, hi],
            None => vec![c.s, c.e],
        }
    }
}
impl Clip {
    pub fn len(&self) -> f32 {
        (self.e - self.s).max(0.0)
    }
}

/// Another scene drawn as a layer. It renders with its own camera, grain,
/// vignette and background, then gets this layer's transform and look.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CompSpec {
    /// The scene JSON (relative to the repo root, or absolute).
    pub path: String,
    /// Seconds into the sub-scene at the layer's `in` time.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub start: f32,
    /// Playback rate (keyframe it to remap time; sub-time is the integral).
    #[serde(default = "one_track", skip_serializing_if = "is_one_track")]
    pub speed: Track<f32>,
    #[serde(default, skip_serializing_if = "is_false", rename = "loop")]
    pub looped: bool,
    #[serde(default, skip_serializing_if = "Edge::is_transparent")]
    pub edge: Edge,
    /// Round the picture's corners (px).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub radius: f32,
    /// Values for the component's `params` (numbers and colors may be keys or expressions).
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub params: serde_json::Map<String, serde_json::Value>,
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}
fn is_false(b: &bool) -> bool {
    !*b
}
fn one_track() -> Track<f32> {
    Track::constant(1.0)
}
fn is_one_track(t: &Track<f32>) -> bool {
    t.is_const(&1.0)
}

/// ∫ track dt from a to b (scene seconds). Constant tracks are exact; keyed
/// ones use the midpoint rule per key segment (never sampling a hold's jump).
pub fn integrate(tr: &Track<f32>, a: f32, b: f32) -> f32 {
    if b < a {
        return -integrate(tr, b, a);
    }
    if b == a {
        return 0.0;
    }
    if !tr.is_animated() {
        return tr.keys[0].v * (b - a);
    }
    let mut cuts: Vec<f32> = vec![a];
    cuts.extend(tr.keys.iter().map(|k| k.t).filter(|&k| k > a && k < b));
    cuts.push(b);
    let mut sum = 0.0;
    for w in cuts.windows(2) {
        let (x0, x1) = (w[0], w[1]);
        let n = 24;
        let h = (x1 - x0) / n as f32;
        for i in 0..n {
            sum += tr.eval(x0 + (i as f32 + 0.5) * h) * h;
        }
    }
    sum
}

/// A stretch of scene time over which a layer's source advances linearly:
/// at scene time `t` in [t0, t1) the source is at `src + (t - t0) * rate`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SourceSpan {
    pub t0: f32,
    pub t1: f32,
    pub src: f32,
    pub rate: f32,
}

impl Layer {
    /// Seconds into the layer's own timeline (the clip list laid end to end,
    /// or the sub-scene) at scene time t: `start + speed·(t − in)`. None for
    /// layers that don't play media.
    pub fn local_time(&self, t: f32) -> Option<f32> {
        match &self.kind {
            LayerKind::Baked(b) => Some(b.start + (t - self.t_in) * b.speed),
            LayerKind::Comp(c) => Some(c.start + integrate(&c.speed, self.t_in, t)),
            _ => None,
        }
    }

    /// Where the source plays at scene time t, through the clip list: what the
    /// audio of this layer should be at t. None outside the layer's in/out,
    /// before the source starts, or past the end of the clip list (unless
    /// looped). Picture holds are ignored (the voice keeps playing). Without
    /// clips, a looped layer wraps at the source's length, which only the
    /// caller knows, so the time is returned unwrapped.
    pub fn source_time(&self, t: f32) -> Option<f32> {
        if t < self.t_in || self.t_out.map_or(false, |o| t >= o) {
            return None;
        }
        let local = self.local_time(t)?;
        match &self.kind {
            LayerKind::Baked(b) if !b.clips.is_empty() => clip_at(&b.clips, local, b.looped).map(|(src, _)| src),
            _ => (local >= 0.0).then_some(local),
        }
    }

    /// The source moment the picture shows at scene time t (seconds): like
    /// `source_time`, but held on the first/last frame past the ends and
    /// clamped by `hold` (per clip and per layer). `fps` is the source frame
    /// rate, so the end holds on the clip's last whole frame.
    pub fn picture_time(&self, t: f32, fps: f32) -> f32 {
        let Some(local) = self.local_time(t) else { return 0.0 };
        let LayerKind::Baked(b) = &self.kind else { return local.max(0.0) };
        let half = 0.5 / fps.max(1.0);
        let mut src = if b.clips.is_empty() {
            local.max(0.0)
        } else {
            let total: f32 = b.clips.iter().map(Clip::len).sum();
            let local = if b.looped && total > 0.0 { local.rem_euclid(total) } else { local };
            match clip_at(&b.clips, local, false) {
                Some((src, k)) => hold(src, b.clips[k].hold),
                None if local < 0.0 => hold(b.clips[0].s, b.clips[0].hold),
                None => {
                    let c = b.clips.last().unwrap();
                    hold((c.e - half).max(c.s), c.hold)
                }
            }
        };
        if let Some(h) = b.hold {
            src = hold(src, Some(h));
        }
        src
    }

    /// Move the layer's `in` to `t_in` keeping its media where it was in
    /// time (trimming the head of a video skips into it, like a real editor).
    pub fn retime_in(&mut self, t_in: f32) {
        let local = self.local_time(t_in);
        match (&mut self.kind, local) {
            (LayerKind::Baked(b), Some(l)) => b.start = l.max(0.0),
            (LayerKind::Comp(c), Some(l)) => c.start = l.max(0.0),
            _ => {}
        }
        self.t_in = t_in;
    }

    /// Scene time [t0, t1) cut into spans where the source advances linearly
    /// (one per clip piece crossed), for mixing a layer's audio in step with
    /// its picture. Empty outside in/out or past the end of the clip list.
    pub fn source_spans(&self, t0: f32, t1: f32) -> Vec<SourceSpan> {
        let a = t0.max(self.t_in);
        let b = self.t_out.map_or(t1, |o| t1.min(o));
        let mut out = vec![];
        if b <= a {
            return out;
        }
        match &self.kind {
            LayerKind::Baked(bk) => {
                let rate = bk.speed;
                if bk.clips.is_empty() || rate <= 0.0 {
                    if let Some(src) = self.local_time(a) {
                        if rate <= 0.0 || src >= 0.0 {
                            out.push(SourceSpan { t0: a, t1: b, src, rate });
                        }
                    }
                    return out;
                }
                let mut cur = a;
                for _ in 0..10_000 {
                    if cur >= b - 1e-6 {
                        break;
                    }
                    let local = self.local_time(cur).unwrap();
                    let total: f32 = bk.clips.iter().map(Clip::len).sum();
                    let local = if bk.looped && total > 0.0 { local.rem_euclid(total) } else { local };
                    let Some((src, k)) = clip_at(&bk.clips, local, false) else {
                        if local < 0.0 {
                            // before the first piece: skip ahead to where it starts
                            cur += -local / rate;
                            continue;
                        }
                        break;
                    };
                    let left = (bk.clips[k].e - src).max(0.0) / rate;
                    let end = b.min(cur + left.max(1e-5));
                    out.push(SourceSpan { t0: cur, t1: end, src, rate });
                    cur = end;
                }
            }
            LayerKind::Comp(c) => {
                if !c.speed.is_animated() {
                    out.push(SourceSpan { t0: a, t1: b, src: self.local_time(a).unwrap(), rate: c.speed.keys[0].v });
                } else {
                    // a time remap: short linear pieces
                    let step = 1.0 / 60.0;
                    let mut cur = a;
                    while cur < b - 1e-6 {
                        let end = b.min(cur + step);
                        let (s0, s1) = (self.local_time(cur).unwrap(), self.local_time(end).unwrap());
                        out.push(SourceSpan { t0: cur, t1: end, src: s0, rate: (s1 - s0) / (end - cur) });
                        cur = end;
                    }
                }
            }
            _ => {}
        }
        out
    }
}

fn hold(src: f32, h: Option<[f32; 2]>) -> f32 {
    match h {
        Some([lo, hi]) if hi >= lo => src.clamp(lo, hi),
        _ => src,
    }
}

/// Clip-list time -> (source time, clip index). None before 0 or past the end
/// (unless looped).
pub fn clip_at(clips: &[Clip], local: f32, looped: bool) -> Option<(f32, usize)> {
    let total: f32 = clips.iter().map(Clip::len).sum();
    let local = if looped && total > 0.0 { local.rem_euclid(total) } else { local };
    if local < 0.0 {
        return None;
    }
    let mut acc = 0.0;
    for (k, c) in clips.iter().enumerate() {
        if local < acc + c.len() {
            return Some((c.s + (local - acc), k));
        }
        acc += c.len();
    }
    None
}

/// Layer-time of each cut between clips (for drawing them on the timeline).
pub fn cut_times(layer: &Layer) -> Vec<f32> {
    let LayerKind::Baked(b) = &layer.kind else { return vec![] };
    if b.clips.len() < 2 || b.speed <= 0.0 {
        return vec![];
    }
    let mut acc = 0.0;
    let mut out = vec![];
    for c in &b.clips[..b.clips.len() - 1] {
        acc += c.len();
        out.push(layer.t_in + (acc - b.start) / b.speed);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::Layer;

    fn video(json: &str) -> Layer {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn clips_map_layer_time_to_source() {
        let l = video(r#"{"id":"face","type":"baked","path":"x.mp4","in":2,"clips":[[10,11],[20,22,20.2,21.5]]}"#);
        assert_eq!(l.source_time(1.0), None);
        assert!((l.source_time(2.5).unwrap() - 10.5).abs() < 1e-5);
        assert!((l.source_time(3.25).unwrap() - 20.25).abs() < 1e-5);
        assert_eq!(l.source_time(5.5), None); // past the clips
        // the picture holds inside the clip's [lo, hi] and on the last frame past the end
        assert!((l.picture_time(3.1, 30.0) - 20.2).abs() < 1e-5);
        assert!((l.picture_time(9.0, 30.0) - 21.5).abs() < 1e-5);
        let spans = l.source_spans(0.0, 10.0);
        assert_eq!(spans.len(), 2);
        assert!((spans[0].t0 - 2.0).abs() < 1e-5 && (spans[0].t1 - 3.0).abs() < 1e-5 && spans[0].src == 10.0);
        assert!((spans[1].t1 - 5.0).abs() < 1e-4 && spans[1].src == 20.0);
        assert_eq!(cut_times(&l), vec![3.0]);
        // round trip keeps the compact array form
        let s = serde_json::to_string(&l.kind).unwrap();
        assert!(s.contains("[10.0,11.0]") && s.contains("[20.0,22.0,20.2,21.5]"), "{s}");
    }

    #[test]
    fn speed_and_time_remap() {
        let l = video(r#"{"id":"v","type":"baked","path":"x.mp4","in":1,"start":0.5,"speed":2}"#);
        assert!((l.source_time(2.0).unwrap() - 2.5).abs() < 1e-5);
        let c = video(r#"{"id":"c","type":"comp","path":"s.json","speed":[{"t":0,"v":1},{"t":2,"v":3}]}"#);
        // ∫ (1 + t) dt from 0 to 2 = 4
        assert!((c.local_time(2.0).unwrap() - 4.0).abs() < 1e-3);
        let plain = video(r#"{"id":"c","type":"comp","path":"s.json"}"#);
        assert_eq!(serde_json::to_value(&plain.kind).unwrap(), serde_json::json!({"type":"comp","path":"s.json"}));
    }
}
