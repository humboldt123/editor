//! Highlighter marks on image layers (kit.py `highlight()`): jittered yellow
//! bands over line boxes, swept left to right box by box, blurred a little and
//! multiplied into the image so the ink stays dark. They are drawn into the
//! layer's texture, so both compositors show them for free; the texture key
//! carries each mark's progress rounded to 0.01.

use crate::anim::Track;
use crate::raster;
use crate::scene::{ImageSpec, Layer};
use image::RgbaImage;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Mark {
    /// Line boxes [x, y, w, h] in the image's source px, swept in this order.
    pub boxes: Vec<[f32; 4]>,
    /// 0..1 of the boxes' total width lit so far (default: all of it).
    #[serde(default = "one_track")]
    pub progress: Track<f32>,
    /// Multiplied into the image (default: the kit's highlighter yellow).
    #[serde(default = "d_yellow", skip_serializing_if = "is_yellow", deserialize_with = "crate::scene::de_rgb")]
    pub color: [u8; 3],
    /// Jitter of the band corners.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub seed: u32,
}
fn one_track() -> Track<f32> {
    Track::constant(1.0)
}
pub const YELLOW: [u8; 3] = [255, 226, 64];
fn d_yellow() -> [u8; 3] {
    YELLOW
}
fn is_yellow(c: &[u8; 3]) -> bool {
    *c == YELLOW
}
fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

impl Mark {
    pub fn new(boxes: Vec<[f32; 4]>) -> Mark {
        Mark { boxes, progress: one_track(), color: YELLOW, seed: 0 }
    }
    /// Progress at t, rounded to 0.01 (what the texture is built with).
    pub fn progress_at(&self, t: f32) -> f32 {
        (self.progress.eval(t).clamp(0.0, 1.0) * 100.0).round() / 100.0
    }
}

/// Source px per screen px for the jitter and blur: the kit draws them on the
/// card at its on-screen size, so they shrink as the layer is scaled up. The
/// plan says what scale the layer is shown at (`with_shown_scale`: its own
/// scale with expressions, scale_xy and parents); without one, the largest
/// keyed scale.
pub fn unit(layer: &Layer) -> f32 {
    let s = SHOWN.with(|c| c.get()).unwrap_or_else(|| {
        let tr = &layer.transform.scale;
        if tr.has_expr() {
            1.0
        } else {
            tr.keys.iter().map(|k| k.v.abs()).fold(0.0f32, f32::max)
        }
    });
    1.0 / s.max(0.05)
}

thread_local! {
    static SHOWN: std::cell::Cell<Option<f32>> = const { std::cell::Cell::new(None) };
}

/// The scale marks are drawn for inside `f` (None: from the layer's keys).
pub fn with_shown_scale<R>(s: Option<f32>, f: impl FnOnce() -> R) -> R {
    let old = SHOWN.with(|c| c.replace(s));
    let r = f();
    SHOWN.with(|c| c.set(old));
    r
}

/// The current `with_shown_scale` value (to carry onto worker threads).
pub fn shown_scale() -> Option<f32> {
    SHOWN.with(|c| c.get())
}

/// The scale an image's marks are drawn for: a keyed scale counts at its
/// largest key (one texture for the whole move, as the kit drew it), an
/// expression at its value now; times scale_xy, a repeater copy's scale and
/// the parents' scale.
pub fn shown_for(layer: &Layer, scale_now: f32, copy_scale: f32, scale_xy: [f32; 2], parents_det: f32) -> f32 {
    let tr = &layer.transform.scale;
    let own = if tr.has_expr() { scale_now.abs() } else { tr.keys.iter().map(|k| k.v.abs()).fold(0.0f32, f32::max) * copy_scale.abs() };
    own * (scale_xy[0] * scale_xy[1]).abs().sqrt() * parents_det.abs().sqrt()
}

/// The spec as it affects pixels at t: each progress becomes its rounded
/// constant, so the texture key changes only when the drawing does.
pub fn spec_at(s: &ImageSpec, t: f32) -> ImageSpec {
    let mut s = s.clone();
    for m in &mut s.marks {
        m.progress = Track::constant(m.progress_at(t));
    }
    s
}

/// Draw the marks into straight-alpha `img`, whose (0,0) is source px `off`.
pub fn apply(img: &mut RgbaImage, marks: &[Mark], t: f32, off: [f32; 2], unit: f32) {
    for m in marks {
        draw(img, m, m.progress_at(t), off, unit);
    }
}

fn draw(img: &mut RgbaImage, m: &Mark, p: f32, off: [f32; 2], unit: f32) {
    if p <= 0.0 || m.boxes.is_empty() {
        return;
    }
    let (cw, ch) = (img.width() as i64, img.height() as i64);
    let boxes: Vec<[f32; 4]> = m.boxes.iter().map(|b| [b[0] - off[0], b[1] - off[1], b[2].max(0.0), b[3].max(0.0)]).collect();
    let marg = (8.0 * unit).ceil() as i64;
    let fmin = |f: &dyn Fn(&[f32; 4]) -> f32| boxes.iter().map(f).fold(f32::INFINITY, f32::min);
    let fmax = |f: &dyn Fn(&[f32; 4]) -> f32| boxes.iter().map(f).fold(f32::NEG_INFINITY, f32::max);
    let bx0 = (fmin(&|b| b[0] - b[3] * 0.15).floor() as i64 - marg).max(0);
    let by0 = (fmin(&|b| b[1]).floor() as i64 - marg).max(0);
    let bx1 = (fmax(&|b| b[0] + b[2] + b[3] * 0.15).ceil() as i64 + marg).min(cw);
    let by1 = (fmax(&|b| b[1] + b[3]).ceil() as i64 + marg).min(ch);
    if bx1 <= bx0 || by1 <= by0 {
        return;
    }
    let (bw, bh) = ((bx1 - bx0) as usize, (by1 - by0) as usize);
    let total: f32 = boxes.iter().map(|b| b[2]).sum();
    let mut done = p * total;
    let mut mask = vec![0.0f32; bw * bh];
    let seed = m.seed.wrapping_mul(0x9E37_79B9) ^ 0x51AB_D00D;
    for (bi, &[x, y, w, h]) in boxes.iter().enumerate() {
        if done <= 0.0 {
            break;
        }
        let ww = w.min(done);
        done -= w;
        let pad = h * 0.08;
        let (y0, y1) = (y + h * 0.14 - by0 as f32, y + h * 0.92 - by0 as f32);
        let x_ = x - bx0 as f32;
        let jit: Vec<f32> = (0..4).map(|k| raster::gauss(bi as u32, k, seed) * 1.2 * unit).collect();
        let xr = x_ + ww + if ww >= w { pad } else { 0.0 };
        let poly = [(x_ - pad + jit[0], y0 + jit[1]), (xr, y0 + jit[2]), (xr, y1 + jit[3]), (x_ - pad, y1)];
        fill_max(&mut mask, bw, bh, &poly, 210.0 / 255.0);
    }
    raster::blur(&mut mask, bw, bh, 1.2 * unit);
    let mult = m.color.map(|c| c as f32 / 255.0);
    for yy in 0..bh {
        for xx in 0..bw {
            let k = mask[yy * bw + xx];
            if k <= 0.0 {
                continue;
            }
            let px = img.get_pixel_mut(bx0 as u32 + xx as u32, by0 as u32 + yy as u32);
            for c in 0..3 {
                // multiply blend; truncates like the kit's astype(uint8)
                px[c] = (px[c] as f32 * (1.0 - k + k * mult[c])).clamp(0.0, 255.0) as u8;
            }
        }
    }
}

/// Fill a polygon (anti-aliased) into a coverage mask, keeping the max where
/// shapes overlap (the kit's polygons overwrite with one gray value).
fn fill_max(mask: &mut [f32], w: usize, h: usize, poly: &[(f32, f32)], v: f32) {
    let mut pb = tiny_skia::PathBuilder::new();
    pb.move_to(poly[0].0, poly[0].1);
    for &(x, y) in &poly[1..] {
        pb.line_to(x, y);
    }
    pb.close();
    let (Some(path), Some(mut pm)) = (pb.finish(), tiny_skia::Pixmap::new(w as u32, h as u32)) else { return };
    let mut paint = tiny_skia::Paint::default();
    paint.set_color_rgba8(255, 255, 255, 255);
    paint.anti_alias = true;
    pm.fill_path(&path, &paint, tiny_skia::FillRule::Winding, tiny_skia::Transform::identity(), None);
    for (o, px) in mask.iter_mut().zip(pm.pixels()) {
        let a = px.alpha() as f32 / 255.0 * v;
        if a > *o {
            *o = a;
        }
    }
}
