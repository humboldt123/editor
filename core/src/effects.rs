//! Effect presets: a few keys (or a shake/wobble entry) added to a layer
//! around a time, the moves the reel scenes repeat (kit.py `back()` pops,
//! subliminal's flash red, the card flip). Existing animation is kept: each
//! effect samples the layer's current values at the ends of its window, so
//! the motion before and after carries on, and only keys of the same
//! property inside the window are replaced.

use crate::anim::{Ease, Key, Lerp, Track};
use crate::scene::{Grade, Layer, LayerKind, Prop, Scene, Shadow, Shake, Wobble};

pub struct Effect {
    pub id: &'static str,
    pub label: &'static str,
    pub tip: &'static str,
}

pub const EFFECTS: &[Effect] = &[
    Effect { id: "flash_red", label: "Flash red", tip: "Tint to red and back over 0.4 s (grade tint 0 → 0.85 → 0)" },
    Effect { id: "drain_grey", label: "Drain to grey", tip: "Saturation down to 0 over 0.6 s" },
    Effect { id: "punch_in", label: "Punch in", tip: "Scale up ×1.15 in 0.12 s and stay" },
    Effect { id: "pop_in", label: "Pop in", tip: "Scale from nothing with an overshoot (back ease) and fade up, 0.35 s" },
    Effect { id: "drop_in", label: "Drop in", tip: "Fall in from above the frame, the shadow closing in as it lands, 0.45 s" },
    Effect { id: "slide_left", label: "Slide in from left", tip: "Slide in from off the left edge with a little overshoot, 0.35 s" },
    Effect { id: "slide_right", label: "Slide in from right", tip: "Slide in from off the right edge with a little overshoot, 0.35 s" },
    Effect { id: "fade_in", label: "Fade in", tip: "Opacity up from 0 over 0.3 s" },
    Effect { id: "fade_out", label: "Fade out", tip: "Opacity down to 0 over 0.3 s" },
    Effect { id: "close", label: "Close", tip: "Shrink a little and fade, like a window closing, 0.18 s" },
    Effect { id: "minimize", label: "Minimize", tip: "Shrink away to the bottom of the canvas, 0.4 s" },
    Effect { id: "maximize", label: "Maximize", tip: "Grow a window to the full canvas, its picture keeping its shape, 0.4 s" },
    Effect { id: "shake", label: "Shake", tip: "A decaying jolt at the playhead (impacts)" },
    Effect { id: "wobble", label: "Wobble idle", tip: "A gentle bob and sway for the whole clip" },
    Effect { id: "typewriter", label: "Typewriter", tip: "Type the text out from the playhead (text layers)" },
    Effect { id: "flip_in", label: "Flip in", tip: "Turn in edge-on like a card, yaw −88° → 0 with a back ease, 0.75 s" },
    Effect { id: "highlight_sweep", label: "Highlight sweep", tip: "Sweep the highlighter marks in from the playhead (images or text with marks)" },
];

pub fn find(id: &str) -> Option<&'static Effect> {
    EFFECTS.iter().find(|e| e.id == id)
}

/// Replace the keys of `tr` inside [first, last] of `keys` with `keys`. A
/// track that isn't animated loses its constant (the first key holds before).
fn put<T: Lerp + PartialEq>(tr: &mut Track<T>, keys: Vec<(f32, T, Ease)>) {
    let (a, b) = (keys[0].0, keys[keys.len() - 1].0);
    if !tr.is_animated() {
        tr.keys.clear();
    }
    tr.keys.retain(|k| k.t < a - 1e-4 || k.t > b + 1e-4);
    for (t, v, ease) in keys {
        tr.keys.push(Key { t: (t * 1000.0).round() / 1000.0, v, ease });
    }
    tr.sort();
}

/// Apply effect `id` to layer `i` at time `t`. The time is pulled inside the
/// clip (a pop on a clip that starts later starts with it).
pub fn apply(scene: &mut Scene, i: usize, id: &str, t: f32) -> Result<(), String> {
    let (cw, ch) = (scene.width as f32, scene.height as f32);
    let dur = scene.duration;
    let l: &mut Layer = scene.layers.get_mut(i).ok_or("no such layer")?;
    let end = l.end(dur);
    if t >= end - 1e-3 {
        return Err(format!("{}: the playhead is past the end of the clip", l.id));
    }
    let t = t.max(l.t_in);
    let tr = &mut l.transform;
    match id {
        "flash_red" => {
            let g = l.grade.get_or_insert_with(Grade::default);
            g.tint_color = [214, 40, 40];
            let (a, b) = (g.tint.eval(t), g.tint.eval(t + 0.4));
            put(&mut g.tint, vec![(t, a, Ease::Smooth), (t + 0.2, 0.85, Ease::Smooth), (t + 0.4, b, Ease::Linear)]);
        }
        "drain_grey" => {
            let g = l.grade.get_or_insert_with(Grade::default);
            let a = g.saturation.eval(t);
            put(&mut g.saturation, vec![(t, a, Ease::Smooth), (t + 0.6, 0.0, Ease::Linear)]);
        }
        "punch_in" => {
            let s = tr.scale.eval(t);
            put(&mut tr.scale, vec![(t, s, Ease::Out), (t + 0.12, s * 1.15, Ease::Linear)]);
        }
        "pop_in" => {
            let s = tr.scale.eval(t + 0.35);
            put(&mut tr.scale, vec![(t, s * 0.05, Ease::Back), (t + 0.35, s, Ease::Linear)]);
            let o = tr.opacity.eval(t + 0.1);
            put(&mut tr.opacity, vec![(t, 0.0, Ease::Smooth), (t + 0.1, o, Ease::Linear)]);
        }
        "drop_in" => {
            let p = tr.position.eval(t + 0.45);
            put(&mut tr.position, vec![(t, [p[0], p[1] - ch], Ease::Back), (t + 0.45, p, Ease::Linear)]);
            let sh = l.shadow.get_or_insert_with(Shadow::default);
            let (dx, dy, al) = (sh.dx.eval(t + 0.45), sh.dy.eval(t + 0.45), sh.alpha.eval(t + 0.45));
            put(&mut sh.dx, vec![(t, dx * 3.0, Ease::In), (t + 0.45, dx, Ease::Linear)]);
            put(&mut sh.dy, vec![(t, dy * 4.0, Ease::In), (t + 0.45, dy, Ease::Linear)]);
            put(&mut sh.alpha, vec![(t, al * 0.35, Ease::In), (t + 0.45, al, Ease::Linear)]);
        }
        "slide_left" | "slide_right" => {
            let p = tr.position.eval(t + 0.35);
            let dx = if id == "slide_left" { -1.1 * cw } else { 1.1 * cw };
            put(&mut tr.position, vec![(t, [p[0] + dx, p[1]], Ease::Back), (t + 0.35, p, Ease::Linear)]);
        }
        "fade_in" => {
            let o = tr.opacity.eval(t + 0.3);
            put(&mut tr.opacity, vec![(t, 0.0, Ease::Smooth), (t + 0.3, o, Ease::Linear)]);
        }
        "fade_out" => {
            let o = tr.opacity.eval(t);
            put(&mut tr.opacity, vec![(t, o, Ease::Smooth), (t + 0.3, 0.0, Ease::Linear)]);
        }
        "close" => {
            let (s, o) = (tr.scale.eval(t), tr.opacity.eval(t));
            put(&mut tr.scale, vec![(t, s, Ease::In), (t + 0.18, s * 0.86, Ease::Linear)]);
            put(&mut tr.opacity, vec![(t, o, Ease::In), (t + 0.18, 0.0, Ease::Linear)]);
        }
        "minimize" => {
            let (p, s, o) = (tr.position.eval(t), tr.scale.eval(t), tr.opacity.eval(t));
            put(&mut tr.position, vec![(t, p, Ease::In), (t + 0.4, [cw / 2.0, ch], Ease::Linear)]);
            put(&mut tr.scale, vec![(t, s, Ease::InOut), (t + 0.4, s * 0.06, Ease::Linear)]);
            put(&mut tr.opacity, vec![(t, o, Ease::In), (t + 0.4, 0.0, Ease::Linear)]);
        }
        "maximize" => {
            let LayerKind::Comp(c) = &mut l.kind else { return Err(format!("{}: only a window can be maximized", l.id)) };
            let Some(max) = c.params.get("max") else { return Err(format!("{}: only a window can be maximized", l.id)) };
            let mut m: Track<f32> = serde_json::from_value(max.clone()).map_err(|e| format!("{}: {e}", l.id))?;
            let v = m.eval(t);
            put(&mut m, vec![(t, v, Ease::InOut), (t + 0.4, 1.0, Ease::Linear)]);
            c.params.insert("max".into(), serde_json::to_value(&m).map_err(|e| e.to_string())?);
            let (p, s, r) = (tr.position.eval(t), tr.scale.eval(t), tr.rotation.eval(t));
            put(&mut tr.position, vec![(t, p, Ease::InOut), (t + 0.4, [cw / 2.0, ch / 2.0], Ease::Linear)]);
            put(&mut tr.scale, vec![(t, s, Ease::InOut), (t + 0.4, 1.0, Ease::Linear)]);
            if r != 0.0 {
                put(&mut tr.rotation, vec![(t, r, Ease::InOut), (t + 0.4, 0.0, Ease::Linear)]);
            }
        }
        "shake" => {
            l.shake.retain(|s| (s.t - t).abs() > 1e-3);
            l.shake.push(Shake::kick((t * 1000.0).round() / 1000.0, 14.0, 0.3));
            l.shake.sort_by(|a, b| a.t.total_cmp(&b.t));
        }
        "wobble" => {
            if !l.wobble.is_empty() {
                return Err(format!("{} already wobbles (see Motion in the inspector)", l.id));
            }
            l.wobble = vec![Wobble { prop: Prop::Y, amp: 4.0, hz: 0.27, phase: 0.0 }, Wobble { prop: Prop::Rotation, amp: -1.2, hz: 0.21, phase: 0.0 }];
        }
        "typewriter" => {
            let LayerKind::Text(s) = &mut l.kind else { return Err(format!("{}: typewriter needs a text layer", l.id)) };
            let n = crate::textfx::full_len(s, t) as f32;
            if n == 0.0 {
                return Err(format!("{}: no text to type", l.id));
            }
            // bubble.py types about 28 characters a second
            let d = (n / 28.0).clamp(0.2, 6.0);
            let r = s.reveal.get_or_insert_with(|| Track::constant(n));
            put(r, vec![(t, 0.0, Ease::Linear), (t + d, n, Ease::Linear)]);
        }
        "flip_in" => {
            let (y, p, s) = (tr.yaw.eval(t + 0.75), tr.pitch.eval(t + 0.75), tr.scale.eval(t + 0.75));
            put(&mut tr.yaw, vec![(t, y - 88.0, Ease::Back), (t + 0.75, y, Ease::Linear)]);
            put(&mut tr.pitch, vec![(t, p + 8.0, Ease::Smooth), (t + 0.75, p, Ease::Linear)]);
            put(&mut tr.scale, vec![(t, s * 0.92, Ease::Smooth), (t + 0.75, s, Ease::Linear)]);
            if l.shadow.is_none() {
                l.shadow = Some(Shadow::new(16.0, 22.0, 0.5));
            }
        }
        "highlight_sweep" => {
            let tracks: Vec<&mut Track<f32>> = match &mut l.kind {
                LayerKind::Image(im) => im.marks.iter_mut().filter(|m| !m.boxes.is_empty()).map(|m| &mut m.progress).collect(),
                LayerKind::Text(tx) => tx.marks.iter_mut().map(|m| &mut m.progress).collect(),
                _ => vec![],
            };
            if tracks.is_empty() {
                return Err(format!("{}: no highlight marks to sweep (add one under Highlight, or draw boxes with the Mark tool, M)", l.id));
            }
            for (k, tr) in tracks.into_iter().enumerate() {
                let t0 = t + k as f32 * 0.9;
                put(tr, vec![(t0, 0.0, Ease::Smooth), (t0 + 0.9, 1.0, Ease::Linear)]);
            }
        }
        _ => return Err(format!("unknown effect \"{id}\"")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene() -> Scene {
        serde_json::from_str(
            r#"{"duration": 6, "layers": [
              {"id": "a", "type": "solid", "color": [0,0,0,255], "size": [10,10], "in": 1,
               "transform": {"position": [500, 600], "scale": [{"t": 0, "v": 1}, {"t": 4, "v": 2}]}},
              {"id": "t", "type": "text", "text": "hello there"}]}"#,
        )
        .unwrap()
    }

    #[test]
    fn pop_keeps_the_rest() {
        let mut s = scene();
        apply(&mut s, 0, "pop_in", 2.0).unwrap();
        let sc = &s.layers[0].transform.scale;
        // the 0 and 4 s keys stay; the pop lands on what the scale was at 2.35
        assert_eq!(sc.keys.len(), 4);
        assert!((sc.eval(2.35) - 1.5875).abs() < 1e-3);
        assert!((sc.eval(2.0) - 1.5875 * 0.05).abs() < 1e-3);
        assert_eq!(sc.eval(4.0), 2.0);
        let op = &s.layers[0].transform.opacity;
        assert_eq!(op.eval(0.5), 0.0, "a constant track becomes the effect's keys");
        assert_eq!(op.eval(3.0), 1.0);
        // before the clip starts the effect starts with the clip
        let mut s = scene();
        apply(&mut s, 0, "fade_out", 0.2).unwrap();
        let op = &s.layers[0].transform.opacity;
        assert_eq!(op.keys.iter().map(|k| (k.t, k.v)).collect::<Vec<_>>(), vec![(1.0, 1.0), (1.3, 0.0)]);
    }

    #[test]
    fn flash_typewriter_and_slides() {
        let mut s = scene();
        apply(&mut s, 0, "flash_red", 1.5).unwrap();
        let g = s.layers[0].grade.as_ref().unwrap();
        assert!((g.tint.eval(1.7) - 0.85).abs() < 1e-4);
        assert_eq!(g.tint.eval(1.4), 0.0);
        assert_eq!(g.tint.eval(2.0), 0.0);
        apply(&mut s, 1, "typewriter", 1.0).unwrap();
        let LayerKind::Text(tx) = &s.layers[1].kind else { panic!() };
        let r = tx.reveal.as_ref().unwrap();
        assert_eq!(r.eval(1.0), 0.0);
        assert_eq!(r.eval(3.0), 11.0);
        assert!(apply(&mut s, 0, "typewriter", 1.0).is_err());
        assert!(apply(&mut s, 0, "highlight_sweep", 1.0).is_err());
        apply(&mut s, 0, "slide_left", 3.0).unwrap();
        let p = &s.layers[0].transform.position;
        assert_eq!(p.eval(3.35), [500.0, 600.0]);
        assert!(p.eval(3.0)[0] < -500.0);
        apply(&mut s, 0, "shake", 3.0).unwrap();
        apply(&mut s, 0, "shake", 3.0).unwrap();
        assert_eq!(s.layers[0].shake.len(), 1);
        apply(&mut s, 0, "wobble", 3.0).unwrap();
        assert!(apply(&mut s, 0, "wobble", 3.0).is_err());
        // a window grows from where it is to the whole canvas; other layers can't
        assert!(apply(&mut s, 0, "maximize", 3.0).is_err());
        let mut w: Scene = serde_json::from_str(r#"{"width": 1920, "height": 1080, "duration": 6, "layers": [{"id": "w", "type": "comp", "path": "w.json", "params": {"max": 0}, "transform": {"position": [400, 300], "scale": 0.8, "rotation": 5}}]}"#).unwrap();
        apply(&mut w, 0, "maximize", 2.0).unwrap();
        let (l, max) = (&w.layers[0], |l: &Layer, t: f32| {
            let LayerKind::Comp(c) = &l.kind else { panic!() };
            serde_json::from_value::<Track<f32>>(c.params["max"].clone()).unwrap().eval(t)
        });
        assert_eq!((l.transform.position.eval(2.0), l.transform.scale.eval(2.0), max(l, 2.0)), ([400.0, 300.0], 0.8, 0.0));
        assert_eq!((l.transform.position.eval(2.4), l.transform.scale.eval(2.4), l.transform.rotation.eval(2.4), max(l, 2.4)), ([960.0, 540.0], 1.0, 0.0, 1.0));
        for e in EFFECTS {
            let mut s = scene();
            let _ = apply(&mut s, 0, e.id, 2.0);
        }
    }
}
