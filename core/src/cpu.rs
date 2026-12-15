//! CPU backend: a multithreaded (rayon) compositor. Samples textures the way
//! the GPU does (trilinear, explicit LOD, clamp-to-edge) and blends in f32, so
//! the two backends agree to within a couple of 8-bit levels.

use crate::plan::{Backend, FramePlan};
use crate::raster::{gauss, Level};
use anyhow::Result;
use rayon::prelude::*;

pub struct Cpu;

impl Backend for Cpu {
    fn name(&self) -> &'static str {
        "cpu"
    }
    fn render(&mut self, plan: &FramePlan) -> Result<image::RgbaImage> {
        Ok(render(plan))
    }
}

#[inline]
fn fetch<const CH: usize>(l: &Level, x: i32, y: i32) -> [f32; CH] {
    let x = x.clamp(0, l.w as i32 - 1) as usize;
    let y = y.clamp(0, l.h as i32 - 1) as usize;
    let i = (y * l.w as usize + x) * CH;
    let px = &l.data[i..i + CH];
    let mut o = [0.0; CH];
    for c in 0..CH {
        o[c] = px[c] as f32;
    }
    o
}

/// Bilinear sample at normalised uv (GPU texel-centre convention). Returns 0..255.
#[inline]
fn bilinear<const CH: usize>(l: &Level, u: f32, v: f32) -> [f32; CH] {
    let x = u * l.w as f32 - 0.5;
    let y = v * l.h as f32 - 0.5;
    let x0 = x.floor();
    let y0 = y.floor();
    let fx = x - x0;
    let fy = y - y0;
    let (xi, yi) = (x0 as i32, y0 as i32);
    let a = fetch::<CH>(l, xi, yi);
    let b = fetch::<CH>(l, xi + 1, yi);
    let cc = fetch::<CH>(l, xi, yi + 1);
    let d = fetch::<CH>(l, xi + 1, yi + 1);
    let w00 = (1.0 - fx) * (1.0 - fy);
    let w10 = fx * (1.0 - fy);
    let w01 = (1.0 - fx) * fy;
    let w11 = fx * fy;
    let mut out = [0.0; CH];
    for c in 0..CH {
        out[c] = a[c] * w00 + b[c] * w10 + cc[c] * w01 + d[c] * w11;
    }
    out
}

#[inline]
fn trilinear<const CH: usize>(levels: &[Level], u: f32, v: f32, lod: f32) -> [f32; CH] {
    let maxl = (levels.len() - 1) as f32;
    let lod = lod.clamp(0.0, maxl);
    let l0 = lod.floor();
    let f = lod - l0;
    let s0 = bilinear::<CH>(&levels[l0 as usize], u, v);
    if f <= 1e-4 {
        return s0;
    }
    let s1 = bilinear::<CH>(&levels[(l0 as usize + 1).min(levels.len() - 1)], u, v);
    let mut o = [0.0; CH];
    for c in 0..CH {
        o[c] = s0[c] + (s1[c] - s0[c]) * f;
    }
    o
}

/// The nearest texel of the nearest mip level (layer `sampling: nearest`).
#[inline]
fn nearest(levels: &[Level], u: f32, v: f32, lod: f32) -> [f32; 4] {
    let l = &levels[(lod.round().max(0.0) as usize).min(levels.len() - 1)];
    let x = ((u * l.w as f32).floor() as i64).clamp(0, l.w as i64 - 1) as usize;
    let y = ((v * l.h as f32).floor() as i64).clamp(0, l.h as i64 - 1) as usize;
    let i = (y * l.w as usize + x) * 4;
    [l.data[i] as f32, l.data[i + 1] as f32, l.data[i + 2] as f32, l.data[i + 3] as f32]
}

/// Output px -> (u, v) in 0..1 texture coordinates and the mip level there:
/// the item's affine, or its homography for layers turned in 3D, then the
/// edge fold if any.
#[inline]
fn tex_coord(it: &crate::plan::DrawItem, x: f32, y: f32, tw: f32, th: f32) -> Option<(f32, f32, f32)> {
    let (p, lod) = match &it.h {
        None => (it.inv.apply([x, y]), it.lod),
        Some((_, hi)) => {
            let q = hi.apply3([x, y]);
            if q[2] <= 1e-9 {
                return None;
            }
            ([q[0] / q[2], q[1] / q[2]], hi.lod_at([x, y]))
        }
    };
    // clamp/reflect past the content rect (edge modes)
    let p = it.edge.as_ref().map_or(p, |e| e.fold(p));
    Some((p[0] / tw, p[1] / th, lod))
}

/// Bounding box in output px of the item's texture rect (plus an offset), clipped.
fn bbox(it: &crate::plan::DrawItem, off: [f32; 2], w: u32, h: u32) -> Option<(usize, usize, usize, usize)> {
    let pts = it.corners()?;
    let x0 = pts.iter().map(|p| p[0]).fold(f32::INFINITY, f32::min) + off[0] - 1.0;
    let x1 = pts.iter().map(|p| p[0]).fold(f32::NEG_INFINITY, f32::max) + off[0] + 1.0;
    let y0 = pts.iter().map(|p| p[1]).fold(f32::INFINITY, f32::min) + off[1] - 1.0;
    let y1 = pts.iter().map(|p| p[1]).fold(f32::NEG_INFINITY, f32::max) + off[1] + 1.0;
    let x0 = x0.floor().max(0.0) as usize;
    let y0 = y0.floor().max(0.0) as usize;
    let x1 = (x1.ceil().max(0.0) as usize).min(w as usize);
    let y1 = (y1.ceil().max(0.0) as usize).min(h as usize);
    (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
}

/// The kit's half-res gaussian grain field for one grain frame, `gw` x `gh` cells
/// (canvas px / 2). Cached: there are only six frames.
fn grain_field(frame: u32, gw: usize, gh: usize) -> std::sync::Arc<Vec<f32>> {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<HashMap<(u32, usize, usize), Arc<Vec<f32>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(f) = cache.lock().unwrap().get(&(frame, gw, gh)) {
        return f.clone();
    }
    let s = frame.wrapping_mul(7919).wrapping_add(17);
    let mut v = vec![0.0f32; (gw + 1) * (gh + 1)];
    v.par_chunks_mut(gw + 1).enumerate().for_each(|(y, row)| {
        for (x, o) in row.iter_mut().enumerate() {
            *o = gauss(x as u32, y as u32, s) * 14.0;
        }
    });
    let v = Arc::new(v);
    cache.lock().unwrap().insert((frame, gw, gh), v.clone());
    v
}

/// Grain at output pixel centre (px, py): the field bilinearly upsampled, 0..255 units.
/// Same maths as grain() in the WGSL shader.
#[inline]
fn grain_at(field: &[f32], gw: usize, gh: usize, px: f32, py: f32, res: f32) -> f32 {
    let gx = (px / res * 0.5 - 0.5).clamp(0.0, gw as f32 - 1.0);
    let gy = (py / res * 0.5 - 0.5).clamp(0.0, gh as f32 - 1.0);
    let x0 = gx.floor();
    let y0 = gy.floor();
    let fx = gx - x0;
    let fy = gy - y0;
    let (xi, yi) = (x0 as usize, y0 as usize);
    let st = gw + 1;
    let g = |x: usize, y: usize| field[y * st + x];
    let top = g(xi, yi) + (g(xi + 1, yi) - g(xi, yi)) * fx;
    let bot = g(xi, yi + 1) + (g(xi + 1, yi + 1) - g(xi, yi + 1)) * fx;
    top + (bot - top) * fy
}

/// A colored, blurred alpha mask (shadow or glow) under a layer: per pixel
/// a = min(mask * alpha, 1) * opacity, blended "over". Same as fs_shadow.
fn draw_mask(buf: &mut [[f32; 4]], w: u32, h: u32, it: &crate::plan::DrawItem, levels: &[Level], sd: &crate::plan::ShadowDraw) {
    let (tw, th) = (it.tex.w as f32, it.tex.h as f32);
    let Some((x0, y0, x1, y1)) = bbox(it, sd.offset, w, h) else { return };
    buf.par_chunks_mut(w as usize).enumerate().skip(y0).take(y1 - y0).for_each(|(y, row)| {
        for x in x0..x1 {
            let Some((u, v, lod)) = tex_coord(it, x as f32 + 0.5 - sd.offset[0], y as f32 + 0.5 - sd.offset[1], tw, th) else { continue };
            if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
                continue;
            }
            let a = (trilinear::<1>(levels, u, v, lod)[0] / 255.0 * sd.alpha).min(1.0) * it.opacity;
            if a <= 0.0 {
                continue;
            }
            let d = &mut row[x];
            for c in 0..3 {
                d[c] = sd.color[c] * a + d[c] * (1.0 - a);
            }
            d[3] = a + d[3] * (1.0 - a);
        }
    });
}

/// A comp item's picture: its plan rendered (premultiplied, one level).
/// The last few are kept, so a held comp frame isn't redrawn.
fn comp_level(key: &str, sub: &FramePlan) -> std::sync::Arc<Level> {
    use std::sync::{Arc, Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<Vec<(String, Arc<Level>)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some((_, l)) = cache.lock().unwrap().iter().find(|(k, _)| k == key) {
        return l.clone();
    }
    let img = crate::prof::time(crate::prof::Stage::CompCpu, || render(sub));
    let l = Arc::new(Level { w: img.width(), h: img.height(), data: crate::raster::premultiply(&img) });
    if !key.contains("#partial") {
        let mut c = cache.lock().unwrap();
        c.insert(0, (key.to_string(), l.clone()));
        c.truncate(4);
    }
    l
}

pub fn render(plan: &FramePlan) -> image::RgbaImage {
    let (w, h) = (plan.width, plan.height);
    let wu = w as usize;
    let bg = plan.background;
    let mut buf: Vec<[f32; 4]> = vec![bg; wu * h as usize];

    for it in &plan.items {
        let tex = &it.tex;
        let comp = match &it.comp {
            Some(sub) if tex.levels.is_empty() => Some(comp_level(&it.key, sub)),
            _ => None,
        };
        let levels: &[Level] = match &comp {
            Some(l) => std::slice::from_ref(&**l),
            None => &tex.levels,
        };
        let (tw, th) = (tex.w as f32, tex.h as f32);
        let op = it.opacity;
        // shadow first, offset in output space, then the glow
        if let (Some(sd), Some(sl)) = (&it.shadow, &tex.shadow) {
            draw_mask(&mut buf, w, h, it, sl, sd);
        }
        if let (Some(gd), Some(gl)) = (&it.glow, &tex.glow) {
            draw_mask(&mut buf, w, h, it, gl, gd);
        }
        let blend = it.blend;
        // an edge mode covers the whole output with the folded picture
        let area = if it.edge.is_some() { (w > 0 && h > 0).then_some((0, 0, w as usize, h as usize)) } else { bbox(it, [0.0, 0.0], w, h) };
        if let Some((x0, y0, x1, y1)) = area {
            buf.par_chunks_mut(wu).enumerate().skip(y0).take(y1 - y0).for_each(|(y, row)| {
                for x in x0..x1 {
                    let Some((u, v, lod)) = tex_coord(it, x as f32 + 0.5, y as f32 + 0.5, tw, th) else { continue };
                    if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
                        continue;
                    }
                    let s = if it.nearest { nearest(levels, u, v, lod) } else { trilinear::<4>(levels, u, v, lod) };
                    let a = s[3] / 255.0 * op;
                    if a <= 0.0 {
                        continue;
                    }
                    let mut s = s;
                    if let Some(g) = &it.grade {
                        let sa = s[3].max(1e-6);
                        let c = crate::scene::grade_rgb([s[0] / sa, s[1] / sa, s[2] / sa], g);
                        for k in 0..3 {
                            s[k] = c[k] * sa;
                        }
                    }
                    if it.shade > 0.0 {
                        for k in 0..3 {
                            s[k] *= 1.0 - it.shade;
                        }
                    }
                    let d = &mut row[x];
                    if blend.is_normal() {
                        for c in 0..3 {
                            d[c] = s[c] / 255.0 * op + d[c] * (1.0 - a);
                        }
                        d[3] = a + d[3] * (1.0 - a);
                    } else {
                        *d = blend.apply([s[0] / 255.0 * op, s[1] / 255.0 * op, s[2] / 255.0 * op, a], *d);
                    }
                }
            });
        }
    }

    // finish: un-premultiply, vignette, grain, quantise
    let mut out = image::RgbaImage::new(w, h);
    let (fw, fh) = (w as f32, h as f32);
    let (gw, gh) = (((w as f32 / plan.res) / 2.0).ceil() as usize + 1, ((h as f32 / plan.res) / 2.0).ceil() as usize + 1);
    let field = if plan.grain != 0.0 { grain_field(plan.grain_frame, gw, gh) } else { std::sync::Arc::new(vec![]) };
    out.as_mut().par_chunks_mut(wu * 4).enumerate().for_each(|(y, row)| {
        for x in 0..wu {
            let s = buf[y * wu + x];
            let a = s[3];
            let mut c = if a > 0.0 { [s[0] / a, s[1] / a, s[2] / a] } else { [0.0; 3] };
            let mut add = 0.0;
            if plan.vignette != 0.0 {
                let xx = (x as f32 + 0.5) / fw * 2.0 - 1.0;
                let yy = (y as f32 + 0.5) / fh * 2.0 - 1.0;
                let k = 1.0 - plan.vignette * (xx * xx * 0.6 + yy * yy * 0.5);
                c.iter_mut().for_each(|v| *v *= k);
            }
            if plan.grain != 0.0 {
                add = grain_at(&field, gw, gh, x as f32 + 0.5, y as f32 + 0.5, plan.res) * plan.grain / 255.0;
            }
            let px = &mut row[x * 4..x * 4 + 4];
            for i in 0..3 {
                px[i] = ((c[i] + add) * 255.0).round().clamp(0.0, 255.0) as u8;
            }
            px[3] = (a * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    });
    out
}
