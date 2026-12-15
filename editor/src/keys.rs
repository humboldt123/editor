//! Type-erased keyframe operations, so the timeline can move, ease, delete and
//! paste keys on any track (f32 or 2D) of any layer or the camera.

use cutout_core::anim::{Ease, Key, Track};
use cutout_core::fx::{Effect, Param};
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
    Yaw,
    Pitch,
    /// Highlighter mark n's sweep progress: image `marks` (line boxes) or
    /// text `marks` (char ranges), resolved by the layer's kind.
    Mark(usize),
    /// Non-uniform scale (transform.scale_xy).
    Stretch,
    /// Shape draw-on.
    Trim,
    /// One shape point.
    Point(u16),
    ShadowX,
    ShadowY,
    ShadowAlpha,
    GlowAlpha,
    /// The scene's music level (dB), shown with the camera rows.
    MusicGain,
    /// Text typewriter: characters shown.
    Reveal,
    /// Bubble tail growth.
    Tail,
    /// A comp's playback rate (time remap).
    Speed,
    /// A number or point parameter of an effect: (effect index in the
    /// stack, parameter index in `def().all_params()`). On the camera
    /// pseudo-layer, the scene's `post` effects.
    Effect(u16, u16),
    /// Mask n's soft edge.
    MaskFeather(u16),
    /// Mask n's opacity.
    MaskOpacity(u16),
    /// An audio layer's level (dB).
    AudioGain,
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
            PropId::Yaw => "Yaw",
            PropId::Pitch => "Pitch",
            PropId::Mark(_) => "Highlight",
            PropId::Stretch => "Stretch",
            PropId::Trim => "Trim",
            PropId::Point(_) => "Point",
            PropId::ShadowX => "Shadow X",
            PropId::ShadowY => "Shadow Y",
            PropId::ShadowAlpha => "Shadow",
            PropId::GlowAlpha => "Glow",
            PropId::MusicGain => "Music dB",
            PropId::Reveal => "Typed",
            PropId::Tail => "Tail",
            PropId::Speed => "Speed",
            PropId::Effect(..) => "Effect",
            PropId::MaskFeather(_) => "Mask feather",
            PropId::MaskOpacity(_) => "Mask opacity",
            PropId::AudioGain => "Gain dB",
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
    if matches!(l.kind, LayerKind::Audio(_)) {
        // sound only: no picture to move
        return extra_props(l);
    }
    let mut v = vec![PropId::Position, PropId::Scale, PropId::Rotation, PropId::Opacity, PropId::Anchor, PropId::Z, PropId::Yaw, PropId::Pitch];
    if let LayerKind::Image(im) = &l.kind {
        v.extend((0..im.marks.len()).map(PropId::Mark));
    }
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
    v.extend(extra_props(l));
    if matches!(l.kind, LayerKind::Comp(_)) {
        v.push(PropId::Speed);
    }
    v
}

/// Props from the shape / blend / glow features (stretch, trim, points, shadow, glow).
pub fn extra_props(l: &Layer) -> Vec<PropId> {
    let mut v = vec![];
    if matches!(l.kind, LayerKind::Audio(_)) {
        v.push(PropId::AudioGain);
    }
    if l.transform.scale_xy.is_some() {
        v.push(PropId::Stretch);
    }
    if let LayerKind::Shape(s) = &l.kind {
        if s.stroke.is_some() {
            v.push(PropId::Trim);
        }
        if s.path.uses_points() {
            v.extend((0..s.points.len().min(u16::MAX as usize)).map(|i| PropId::Point(i as u16)));
        }
    }
    if l.shadow.is_some() {
        v.extend([PropId::ShadowX, PropId::ShadowY, PropId::ShadowAlpha]);
    }
    if l.glow.is_some() {
        v.push(PropId::GlowAlpha);
    }
    v.extend(effect_props(&l.effects));
    for k in 0..l.mask.len().min(u16::MAX as usize) {
        v.extend([PropId::MaskFeather(k as u16), PropId::MaskOpacity(k as u16)]);
    }
    v
}

/// The animated number/point parameters of an effect stack (a timeline row
/// each; still ones are keyed from the inspector's diamonds first).
pub fn effect_props(fx: &[Effect]) -> Vec<PropId> {
    let mut v = vec![];
    for (e, f) in fx.iter().enumerate().take(u16::MAX as usize) {
        let Some(d) = f.def() else { continue };
        for (p, pd) in d.all_params().enumerate() {
            let animated = match f.get(pd.name) {
                Some(Param::Num(t)) => t.is_animated(),
                Some(Param::Vec2(t)) => t.is_animated(),
                _ => false,
            };
            if animated {
                v.push(PropId::Effect(e as u16, p as u16));
            }
        }
    }
    v
}

fn effect_param_name(f: &Effect, p: u16) -> Option<&'static str> {
    f.def()?.all_params().nth(p as usize).map(|d| d.name)
}

fn effect_track(fx: &[Effect], e: u16, p: u16) -> Option<&dyn KeyOps> {
    let f = fx.get(e as usize)?;
    match f.get(effect_param_name(f, p)?)? {
        Param::Num(t) => Some(t),
        Param::Vec2(t) => Some(t),
        _ => None,
    }
}

fn effect_track_mut(fx: &mut [Effect], e: u16, p: u16) -> Option<&mut dyn KeyOps> {
    let f = fx.get_mut(e as usize)?;
    let name = effect_param_name(f, p)?;
    match f.params.iter_mut().find(|q| q.0 == name).map(|q| &mut q.1)? {
        Param::Num(t) => Some(t),
        Param::Vec2(t) => Some(t),
        _ => None,
    }
}

/// Key the current value at t on an effect parameter (stored ones only).
pub fn key_effect_here(fx: &mut [Effect], p: PropId, t: f32, eps: f32) {
    let PropId::Effect(e, k) = p else { return };
    let Some(f) = fx.get_mut(e as usize) else { return };
    let Some(name) = effect_param_name(f, k) else { return };
    match f.params.iter_mut().find(|q| q.0 == name).map(|q| &mut q.1) {
        Some(Param::Num(tr)) => add_here(tr, t, eps),
        Some(Param::Vec2(tr)) => add_here(tr, t, eps),
        _ => {}
    }
}

fn add_here<T: cutout_core::anim::Lerp + PartialEq>(tr: &mut Track<T>, t: f32, eps: f32) {
    let v = tr.eval_keys(t);
    if !tr.is_animated() && tr.keys[0].t == 0.0 && t > eps {
        tr.keys[0].ease = Ease::Smooth;
    }
    tr.add_key(t, v, eps, Ease::Smooth);
}

/// A row's name: the effect and parameter for effect rows ("Blur · radius"),
/// the mask number for mask rows, else the prop's label.
pub fn prop_label(s: &Scene, layer: usize, p: PropId) -> String {
    match p {
        PropId::Effect(e, k) => {
            let fx = if layer == CAMERA { Some(&s.post) } else { s.layers.get(layer).map(|l| &l.effects) };
            let Some(f) = fx.and_then(|fx| fx.get(e as usize)) else { return "Effect".into() };
            let Some(d) = f.def() else { return f.kind.clone() };
            let n = effect_param_name(f, k).unwrap_or("?").replace('_', " ");
            format!("{} {n}", d.label)
        }
        PropId::MaskFeather(k) => format!("Mask {} feather", k + 1),
        PropId::MaskOpacity(k) => format!("Mask {} opacity", k + 1),
        _ => p.label().to_string(),
    }
}

fn extra_track(l: &Layer, p: PropId) -> Option<&dyn KeyOps> {
    Some(match p {
        PropId::Stretch => l.transform.scale_xy.as_ref()?,
        PropId::Trim => match &l.kind {
            LayerKind::Shape(s) => &s.trim,
            _ => return None,
        },
        PropId::Point(i) => match &l.kind {
            LayerKind::Shape(s) => s.points.get(i as usize)?,
            _ => return None,
        },
        PropId::ShadowX => &l.shadow.as_ref()?.dx,
        PropId::ShadowY => &l.shadow.as_ref()?.dy,
        PropId::ShadowAlpha => &l.shadow.as_ref()?.alpha,
        PropId::GlowAlpha => &l.glow.as_ref()?.alpha,
        PropId::Effect(e, k) => return effect_track(&l.effects, e, k),
        PropId::MaskFeather(k) => &l.mask.get(k as usize)?.feather,
        PropId::MaskOpacity(k) => &l.mask.get(k as usize)?.opacity,
        PropId::AudioGain => match &l.kind {
            LayerKind::Audio(a) => &a.gain_db,
            _ => return None,
        },
        _ => return None,
    })
}

fn extra_track_mut(l: &mut Layer, p: PropId) -> Option<&mut dyn KeyOps> {
    Some(match p {
        PropId::Stretch => l.transform.scale_xy.as_mut()?,
        PropId::Trim => match &mut l.kind {
            LayerKind::Shape(s) => &mut s.trim,
            _ => return None,
        },
        PropId::Point(i) => match &mut l.kind {
            LayerKind::Shape(s) => s.points.get_mut(i as usize)?,
            _ => return None,
        },
        PropId::ShadowX => &mut l.shadow.as_mut()?.dx,
        PropId::ShadowY => &mut l.shadow.as_mut()?.dy,
        PropId::ShadowAlpha => &mut l.shadow.as_mut()?.alpha,
        PropId::GlowAlpha => &mut l.glow.as_mut()?.alpha,
        PropId::Effect(e, k) => return effect_track_mut(&mut l.effects, e, k),
        PropId::MaskFeather(k) => &mut l.mask.get_mut(k as usize)?.feather,
        PropId::MaskOpacity(k) => &mut l.mask.get_mut(k as usize)?.opacity,
        PropId::AudioGain => match &mut l.kind {
            LayerKind::Audio(a) => &mut a.gain_db,
            _ => return None,
        },
        _ => return None,
    })
}

/// Key the current value at t on one of the extra props (the timeline's ◆ toggle).
pub fn key_extra_here(l: &mut Layer, p: PropId, t: f32, eps: f32) {
    match p {
        PropId::Effect(..) => key_effect_here(&mut l.effects, p, t, eps),
        PropId::MaskFeather(k) | PropId::MaskOpacity(k) => {
            if let Some(m) = l.mask.get_mut(k as usize) {
                add_here(if matches!(p, PropId::MaskFeather(_)) { &mut m.feather } else { &mut m.opacity }, t, eps)
            }
        }
        PropId::Stretch => {
            if let Some(tr) = &mut l.transform.scale_xy {
                add_here(tr, t, eps)
            }
        }
        PropId::Point(i) => {
            if let LayerKind::Shape(s) = &mut l.kind {
                if let Some(tr) = s.points.get_mut(i as usize) {
                    add_here(tr, t, eps)
                }
            }
        }
        PropId::Trim => {
            if let LayerKind::Shape(s) = &mut l.kind {
                add_here(&mut s.trim, t, eps)
            }
        }
        PropId::ShadowX | PropId::ShadowY | PropId::ShadowAlpha => {
            if let Some(sh) = &mut l.shadow {
                add_here(
                    match p {
                        PropId::ShadowX => &mut sh.dx,
                        PropId::ShadowY => &mut sh.dy,
                        _ => &mut sh.alpha,
                    },
                    t,
                    eps,
                )
            }
        }
        PropId::GlowAlpha => {
            if let Some(g) = &mut l.glow {
                add_here(&mut g.alpha, t, eps)
            }
        }
        PropId::AudioGain => {
            if let LayerKind::Audio(a) = &mut l.kind {
                add_here(&mut a.gain_db, t, eps)
            }
        }
        _ => {}
    }
}

/// Shift the extra props' keys by d seconds (moving a clip in time).
pub fn shift_extra(l: &mut Layer, d: f32) {
    let props = extra_props(l);
    for p in props {
        if let Some(tr) = extra_track_mut(l, p) {
            if tr.len() > 1 {
                for i in 0..tr.len() {
                    let t = tr.time(i);
                    tr.set_time(i, t + d);
                }
            }
        }
    }
}

pub fn camera_props(s: &Scene) -> Vec<PropId> {
    let mut v = vec![PropId::Zoom];
    if s.camera.focus.is_some() {
        v.push(PropId::Focus);
    }
    if s.music.is_some() {
        v.push(PropId::MusicGain);
    }
    v.extend(effect_props(&s.post));
    v
}

pub fn track<'a>(s: &'a Scene, layer: usize, p: PropId) -> Option<&'a dyn KeyOps> {
    if layer == CAMERA {
        return match p {
            PropId::Zoom => Some(&s.camera.zoom),
            PropId::Focus => s.camera.focus.as_ref().map(|t| t as &dyn KeyOps),
            PropId::MusicGain => s.music.as_ref().map(|m| &m.gain_db as &dyn KeyOps),
            PropId::Effect(e, k) => effect_track(&s.post, e, k),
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
        PropId::Yaw => &tr.yaw,
        PropId::Pitch => &tr.pitch,
        PropId::Mark(n) => match &l.kind {
            LayerKind::Image(im) => &im.marks.get(n)?.progress,
            LayerKind::Text(t) => &t.marks.get(n)?.progress,
            _ => return None,
        },
        PropId::Reveal | PropId::Tail => match &l.kind {
            LayerKind::Text(t) => match p {
                PropId::Reveal => t.reveal.as_ref()?,
                PropId::Tail => &t.tail.as_ref()?.progress,
                _ => return None,
            },
            _ => return None,
        },
        PropId::Speed => match &l.kind {
            LayerKind::Comp(c) => &c.speed,
            _ => return None,
        },
        _ => return extra_track(l, p),
    })
}

pub fn track_mut<'a>(s: &'a mut Scene, layer: usize, p: PropId) -> Option<&'a mut dyn KeyOps> {
    if layer == CAMERA {
        return match p {
            PropId::Zoom => Some(&mut s.camera.zoom),
            PropId::Focus => s.camera.focus.as_mut().map(|t| t as &mut dyn KeyOps),
            PropId::MusicGain => s.music.as_mut().map(|m| &mut m.gain_db as &mut dyn KeyOps),
            PropId::Effect(e, k) => effect_track_mut(&mut s.post, e, k),
            _ => None,
        };
    }
    let l = s.layers.get_mut(layer)?;
    match p {
        PropId::Brightness => return Some(&mut l.grade.as_mut()?.brightness),
        PropId::Contrast => return Some(&mut l.grade.as_mut()?.contrast),
        PropId::Saturation => return Some(&mut l.grade.as_mut()?.saturation),
        PropId::Tint => return Some(&mut l.grade.as_mut()?.tint),
        PropId::Mark(n) => {
            return match &mut l.kind {
                LayerKind::Image(im) => Some(&mut im.marks.get_mut(n)?.progress),
                LayerKind::Text(t) => Some(&mut t.marks.get_mut(n)?.progress),
                _ => None,
            }
        }
        PropId::Reveal | PropId::Tail => return text_fx_track(l, p).map(|t| t as &mut dyn KeyOps),
        PropId::Stretch | PropId::Trim | PropId::Point(_) | PropId::ShadowX | PropId::ShadowY | PropId::ShadowAlpha | PropId::GlowAlpha | PropId::Effect(..) | PropId::MaskFeather(_) | PropId::MaskOpacity(_) => return extra_track_mut(l, p),
        PropId::Speed => {
            return match &mut l.kind {
                LayerKind::Comp(c) => Some(&mut c.speed),
                _ => None,
            }
        }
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
        PropId::Yaw => &mut tr.yaw,
        PropId::Pitch => &mut tr.pitch,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effect_and_mask_rows() {
        let s: Scene = serde_json::from_str(
            r#"{"width": 100, "height": 100, "fps": 30, "duration": 2,
                "post": [{"type": "blur", "radius": [{"t": 0, "v": 0}, {"t": 1, "v": 8}]}],
                "layers": [{"id": "a", "type": "solid", "color": [255, 0, 0, 255], "size": [50, 50],
                            "effects": [{"type": "blur", "radius": 4}, {"type": "blur", "radius": [{"t": 0, "v": 1}, {"t": 1, "v": 9}]}],
                            "mask": {"shape": "ellipse", "size": [50, 50]}}]}"#,
        )
        .unwrap();
        let mut s = s;
        let l = &s.layers[0];
        let props = props_of(l);
        // only the animated parameter gets a row; masks always do
        assert!(props.contains(&PropId::Effect(1, 0)) && !props.contains(&PropId::Effect(0, 0)));
        assert!(props.contains(&PropId::MaskFeather(0)) && props.contains(&PropId::MaskOpacity(0)));
        assert_eq!(track(&s, 0, PropId::Effect(1, 0)).unwrap().len(), 2);
        assert_eq!(prop_label(&s, 0, PropId::Effect(1, 0)), "Gaussian blur radius");
        assert!(camera_props(&s).contains(&PropId::Effect(0, 0)));
        assert_eq!(track(&s, CAMERA, PropId::Effect(0, 0)).unwrap().len(), 2);
        // key the still mask feather and the effect radius from the timeline
        key_extra_here(&mut s.layers[0], PropId::MaskFeather(0), 0.5, 0.01);
        key_extra_here(&mut s.layers[0], PropId::Effect(1, 0), 0.5, 0.01);
        assert_eq!(track(&s, 0, PropId::MaskFeather(0)).unwrap().len(), 2);
        assert_eq!(track(&s, 0, PropId::Effect(1, 0)).unwrap().len(), 3);
        // moving the clip moves effect keys too
        shift_extra(&mut s.layers[0], 1.0);
        assert_eq!(track(&s, 0, PropId::Effect(1, 0)).unwrap().time(0), 1.0);
        track_mut(&mut s, 0, PropId::Effect(1, 0)).unwrap().remove(0);
        assert_eq!(track(&s, 0, PropId::Effect(1, 0)).unwrap().len(), 2);
    }
}
