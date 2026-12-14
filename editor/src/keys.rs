//! Type-erased keyframe operations, so the timeline can move, ease, delete and
//! paste keys on any track (f32 or 2D) of any layer or the camera.

use cutout_core::anim::{Ease, Key, Track};
use cutout_core::{Layer, LayerKind, Scene};
use serde::{de::DeserializeOwned, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PropId {
    Position,
    Scale,
    Rotation,
    Opacity,
    Anchor,
    Z,
    Value,
    Zoom,
    Focus,
    Brightness,
    Contrast,
    Saturation,
    Tint,
    /// Text typewriter: characters shown.
    Reveal,
    /// Bubble tail growth.
    Tail,
    /// Highlighter mark k's sweep.
    Mark(usize),
}

impl PropId {
    pub fn label(&self) -> &'static str {
        match self {
            PropId::Position => "Position",
            PropId::Scale => "Scale",
            PropId::Rotation => "Rotation",
            PropId::Opacity => "Opacity",
            PropId::Anchor => "Anchor",
            PropId::Z => "Z order",
            PropId::Value => "Counter",
            PropId::Zoom => "Zoom",
            PropId::Focus => "Focus",
            PropId::Brightness => "Brightness",
            PropId::Contrast => "Contrast",
            PropId::Saturation => "Saturation",
            PropId::Tint => "Tint",
            PropId::Reveal => "Typed",
            PropId::Tail => "Tail",
            PropId::Mark(_) => "Highlight",
        }
    }
}

/// The camera, as a pseudo-layer index.
pub const CAMERA: usize = usize::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct KeyRef {
    pub layer: usize,
    pub prop: PropId,
    pub idx: usize,
}

pub trait KeyOps {
    fn len(&self) -> usize;
    fn time(&self, i: usize) -> f32;
    fn set_time(&mut self, i: usize, t: f32);
    fn ease(&self, i: usize) -> Ease;
    fn set_ease(&mut self, i: usize, e: Ease);
    fn remove(&mut self, i: usize);
    /// Sort by time; returns old index -> new index.
    fn sort_map(&mut self) -> Vec<usize>;
    fn key_json(&self, i: usize) -> serde_json::Value;
    /// Insert a key (from key_json) at time t, replacing one already there.
    fn insert_json(&mut self, t: f32, v: &serde_json::Value, eps: f32) -> Option<usize>;
    fn value_text(&self, t: f32) -> String;
}

pub trait ValueText {
    fn text(&self) -> String;
}
impl ValueText for f32 {
    fn text(&self) -> String {
        format!("{self:.2}")
    }
}
impl ValueText for [f32; 2] {
    fn text(&self) -> String {
        format!("{:.0}, {:.0}", self[0], self[1])
    }
}

impl<T: Clone + Serialize + DeserializeOwned + cutout_core::anim::Lerp + ValueText> KeyOps for Track<T> {
    fn len(&self) -> usize {
        self.keys.len()
    }
    fn time(&self, i: usize) -> f32 {
        self.keys[i].t
    }
    fn set_time(&mut self, i: usize, t: f32) {
        self.keys[i].t = t;
    }
    fn ease(&self, i: usize) -> Ease {
        self.keys[i].ease
    }
    fn set_ease(&mut self, i: usize, e: Ease) {
        self.keys[i].ease = e;
    }
    fn remove(&mut self, i: usize) {
        if self.keys.len() > 1 {
            self.keys.remove(i);
        }
        if self.keys.len() == 1 {
            // a lone key is the constant value
            self.keys[0].t = 0.0;
        }
    }
    fn sort_map(&mut self) -> Vec<usize> {
        let mut perm: Vec<usize> = (0..self.keys.len()).collect();
        perm.sort_by(|&a, &b| self.keys[a].t.total_cmp(&self.keys[b].t));
        let old = std::mem::take(&mut self.keys);
        let mut map = vec![0; old.len()];
        for (new, &o) in perm.iter().enumerate() {
            map[o] = new;
        }
        self.keys = perm.iter().map(|&o| old[o].clone()).collect();
        map
    }
    fn key_json(&self, i: usize) -> serde_json::Value {
        serde_json::to_value(&self.keys[i]).unwrap()
    }
    fn insert_json(&mut self, t: f32, v: &serde_json::Value, eps: f32) -> Option<usize> {
        let mut k: Key<T> = serde_json::from_value(v.clone()).ok()?;
        k.t = t;
        if !self.is_animated() && self.keys[0].t == 0.0 && t > eps {
            // the constant stays as a key at 0 so the paste becomes a move
            self.keys[0].ease = Ease::Smooth;
        }
        if let Some(i) = self.key_near(t, eps) {
            self.keys[i] = k;
        } else {
            self.keys.push(k);
        }
        self.sort();
        self.key_near(t, eps)
    }
    fn value_text(&self, t: f32) -> String {
        self.eval(t).text()
    }
}

pub fn props_of(l: &Layer) -> Vec<PropId> {
    let mut v = vec![PropId::Position, PropId::Scale, PropId::Rotation, PropId::Opacity, PropId::Anchor, PropId::Z];
    if let LayerKind::Text(t) = &l.kind {
        if t.value.is_some() {
            v.push(PropId::Value);
        }
        if t.reveal.is_some() {
            v.push(PropId::Reveal);
        }
        if t.tail.is_some() {
            v.push(PropId::Tail);
        }
        v.extend((0..t.marks.len()).map(PropId::Mark));
    }
    if l.grade.is_some() {
        v.extend([PropId::Brightness, PropId::Contrast, PropId::Saturation, PropId::Tint]);
    }
    v
}

pub fn camera_props(s: &Scene) -> Vec<PropId> {
    let mut v = vec![PropId::Zoom];
    if s.camera.focus.is_some() {
        v.push(PropId::Focus);
    }
    v
}

pub fn track<'a>(s: &'a Scene, layer: usize, p: PropId) -> Option<&'a dyn KeyOps> {
    if layer == CAMERA {
        return match p {
            PropId::Zoom => Some(&s.camera.zoom),
            PropId::Focus => s.camera.focus.as_ref().map(|t| t as &dyn KeyOps),
            _ => None,
        };
    }
    let l = s.layers.get(layer)?;
    let tr = &l.transform;
    Some(match p {
        PropId::Position => &tr.position,
        PropId::Scale => &tr.scale,
        PropId::Rotation => &tr.rotation,
        PropId::Opacity => &tr.opacity,
        PropId::Anchor => &tr.anchor,
        PropId::Z => &tr.z,
        PropId::Value => match &l.kind {
            LayerKind::Text(t) => t.value.as_ref()?,
            _ => return None,
        },
        PropId::Brightness => &l.grade.as_ref()?.brightness,
        PropId::Contrast => &l.grade.as_ref()?.contrast,
        PropId::Saturation => &l.grade.as_ref()?.saturation,
        PropId::Tint => &l.grade.as_ref()?.tint,
        PropId::Reveal | PropId::Tail | PropId::Mark(_) => match &l.kind {
            LayerKind::Text(t) => match p {
                PropId::Reveal => t.reveal.as_ref()?,
                PropId::Tail => &t.tail.as_ref()?.progress,
                PropId::Mark(k) => &t.marks.get(k)?.progress,
                _ => return None,
            },
            _ => return None,
        },
        _ => return None,
    })
}

pub fn track_mut<'a>(s: &'a mut Scene, layer: usize, p: PropId) -> Option<&'a mut dyn KeyOps> {
    if layer == CAMERA {
        return match p {
            PropId::Zoom => Some(&mut s.camera.zoom),
            PropId::Focus => s.camera.focus.as_mut().map(|t| t as &mut dyn KeyOps),
            _ => None,
        };
    }
    let l = s.layers.get_mut(layer)?;
    match p {
        PropId::Brightness => return Some(&mut l.grade.as_mut()?.brightness),
        PropId::Contrast => return Some(&mut l.grade.as_mut()?.contrast),
        PropId::Saturation => return Some(&mut l.grade.as_mut()?.saturation),
        PropId::Tint => return Some(&mut l.grade.as_mut()?.tint),
        PropId::Reveal | PropId::Tail | PropId::Mark(_) => return text_fx_track(l, p).map(|t| t as &mut dyn KeyOps),
        _ => {}
    }
    let tr = &mut l.transform;
    Some(match p {
        PropId::Position => &mut tr.position,
        PropId::Scale => &mut tr.scale,
        PropId::Rotation => &mut tr.rotation,
        PropId::Opacity => &mut tr.opacity,
        PropId::Anchor => &mut tr.anchor,
        PropId::Z => &mut tr.z,
        PropId::Value => match &mut l.kind {
            LayerKind::Text(t) => t.value.as_mut()?,
            _ => return None,
        },
        _ => return None,
    })
}

/// Every key of every track in the scene (for snapping and marquee selection).
pub fn all_keys(s: &Scene) -> Vec<(KeyRef, f32)> {
    let mut out = vec![];
    let mut push = |layer: usize, props: Vec<PropId>| {
        for p in props {
            if let Some(tr) = track(s, layer, p) {
                if tr.len() > 1 {
                    for i in 0..tr.len() {
                        out.push((KeyRef { layer, prop: p, idx: i }, tr.time(i)));
                    }
                }
            }
        }
    };
    push(CAMERA, camera_props(s));
    for (i, l) in s.layers.iter().enumerate() {
        push(i, props_of(l));
    }
    out
}

/// A text layer's typewriter, tail or highlight track.
pub fn text_fx_track(l: &mut Layer, p: PropId) -> Option<&mut Track<f32>> {
    let LayerKind::Text(t) = &mut l.kind else { return None };
    match p {
        PropId::Reveal => t.reveal.as_mut(),
        PropId::Tail => t.tail.as_mut().map(|tl| &mut tl.progress),
        PropId::Mark(k) => t.marks.get_mut(k).map(|m| &mut m.progress),
        _ => None,
    }
}

/// Every typewriter/tail/highlight track of a layer (to move with its clip).
pub fn text_fx_tracks(l: &mut Layer) -> Vec<&mut Track<f32>> {
    let LayerKind::Text(t) = &mut l.kind else { return vec![] };
    let mut v: Vec<&mut Track<f32>> = vec![];
    if let Some(r) = &mut t.reveal {
        v.push(r);
    }
    if let Some(tl) = &mut t.tail {
        v.push(&mut tl.progress);
    }
    v.extend(t.marks.iter_mut().map(|m| &mut m.progress));
    v
}
