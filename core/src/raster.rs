//! CPU-side pixel work done once per texture: colour adjust, the sticker
//! outline, the shadow mask, text and box shapes, and mipmaps. Both render
//! backends draw the textures this produces, so they agree on how layers look.

use crate::scene::{Adjust, Rgba, Sticker, TextBox};
use image::RgbaImage;

/// A texture ready to draw: premultiplied RGBA8 with a full mip chain, plus an
/// optional blurred alpha mask (same size) for the drop shadow.
pub struct Tex {
    pub w: u32,
    pub h: u32,
    /// Where the layer's own (0,0) sits inside the texture, in texture px (padding).
    pub origin: [f32; 2],
    /// The layer's own size in px (anchor and bounds use this, not the padded size).
    pub size: [f32; 2],
    pub levels: Vec<Level>,
    pub shadow: Option<Vec<Level>>,
    /// Blurred alpha mask for the glow (its own blur radius).
    pub glow: Option<Vec<Level>>,
}

pub struct Level {
    pub w: u32,
    pub h: u32,
    /// RGBA8 premultiplied for colour levels; one byte per px for shadow masks.
    pub data: Vec<u8>,
}

impl Tex {
    pub fn bytes(&self) -> usize {
        let masks = |m: &Option<Vec<Level>>| m.as_ref().map_or(0, |s| s.iter().map(|l| l.data.len()).sum::<usize>());
        self.levels.iter().map(|l| l.data.len()).sum::<usize>() + masks(&self.shadow) + masks(&self.glow)
    }
}

// ---------------------------------------------------------------------------
// hashing / noise shared with the GPU shaders (keep in sync with wgsl)

#[inline]
pub fn pcg(v: u32) -> u32 {
    let state = v.wrapping_mul(747796405).wrapping_add(2891336453);
    let word = ((state >> ((state >> 28) + 4)) ^ state).wrapping_mul(277803737);
    (word >> 22) ^ word
}
#[inline]
pub fn hash2(x: u32, y: u32, s: u32) -> u32 {
    pcg(x ^ pcg(y ^ pcg(s)))
}
#[inline]
pub fn unit(h: u32) -> f32 {
    (h >> 8) as f32 * (1.0 / 16777216.0)
}
/// Approximately standard normal: sum of four uniforms (Irwin–Hall), scaled.
#[inline]
pub fn gauss(x: u32, y: u32, s: u32) -> f32 {
    let h0 = hash2(x, y, s);
    let h1 = pcg(h0);
    let h2 = pcg(h1);
    let h3 = pcg(h2);
    (unit(h0) + unit(h1) + unit(h2) + unit(h3) - 2.0) * 1.7320508
}

// ---------------------------------------------------------------------------
// straight-alpha f32 helpers

pub fn adjust(img: &mut RgbaImage, a: &Adjust) {
    if a.is_identity() {
        return;
    }
    let (w, h) = img.dimensions();
    for (x, y, p) in img.enumerate_pixels_mut() {
        let mut c = [p[0] as f32, p[1] as f32, p[2] as f32];
        if a.saturation != 1.0 {
            let l = 0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2];
            for v in &mut c {
                *v = l + (*v - l) * a.saturation;
            }
        }
        let mut k = a.brightness;
        if a.vignette != 0.0 {
            let xx = (x as f32 + 0.5) / w as f32 * 2.0 - 1.0;
            let yy = (y as f32 + 0.5) / h as f32 * 2.0 - 1.0;
            k *= 1.0 - a.vignette * (xx * xx * 0.6 + yy * yy * 0.5);
        }
        for i in 0..3 {
            p[i] = (c[i] * k).round().clamp(0.0, 255.0) as u8;
        }
    }
}

/// Separable gaussian blur of a single channel, in place.
pub fn blur(buf: &mut [f32], w: usize, h: usize, sigma: f32) {
    use rayon::prelude::*;
    if sigma <= 0.05 || w == 0 || h == 0 {
        return;
    }
    let r = (sigma * 3.0).ceil() as i32;
    let mut k: Vec<f32> = (-r..=r).map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp()).collect();
    let s: f32 = k.iter().sum();
    k.iter_mut().for_each(|v| *v /= s);
    // rows in parallel; each pixel sums its taps in the same order as ever
    let mut tmp = vec![0.0f32; w * h];
    let ru = r as usize;
    tmp.par_chunks_mut(w).zip(buf.par_chunks(w)).for_each(|(out, row)| {
        // the row with its end pixels repeated r times each side (= clamped reads)
        let mut ext = Vec::with_capacity(w + 2 * ru);
        ext.extend(std::iter::repeat(row[0]).take(ru));
        ext.extend_from_slice(row);
        ext.extend(std::iter::repeat(row[w - 1]).take(ru));
        for (j, kv) in k.iter().enumerate() {
            for (o, s) in out.iter_mut().zip(&ext[j..j + w]) {
                *o += s * kv;
            }
        }
    });
    // the vertical pass a whole output row at a time (cache-friendly, same sums)
    buf.par_chunks_mut(w).enumerate().for_each(|(y, out)| {
        out.fill(0.0);
        for (j, kv) in k.iter().enumerate() {
            let yy = (y as i32 + j as i32 - r).clamp(0, h as i32 - 1) as usize;
            let src = &tmp[yy * w..(yy + 1) * w];
            for (o, s) in out.iter_mut().zip(src) {
                *o += s * kv;
            }
        }
    });
}

/// Squared euclidean distance to the nearest `true` cell (Felzenszwalb & Huttenlocher).
fn edt(inside: &[bool], w: usize, h: usize) -> Vec<f32> {
    use rayon::prelude::*;
    const INF: f32 = 1e20;
    // one line's 1D transform (each line independent: columns, then rows, in parallel)
    fn pass(line: &[f32], out: &mut [f32]) {
        let len = line.len();
        let mut v = vec![0usize; len];
        let mut z = vec![0.0f32; len + 1];
        let mut k = 0usize;
        v[0] = 0;
        z[0] = -INF;
        z[1] = INF;
        for q in 1..len {
            loop {
                let p = v[k];
                let s = ((line[q] + (q * q) as f32) - (line[p] + (p * p) as f32)) / (2.0 * q as f32 - 2.0 * p as f32);
                if s <= z[k] {
                    if k == 0 {
                        v[0] = q;
                        z[0] = -INF;
                        z[1] = INF;
                        break;
                    }
                    k -= 1;
                } else {
                    k += 1;
                    v[k] = q;
                    z[k] = s;
                    z[k + 1] = INF;
                    break;
                }
            }
        }
        k = 0;
        for (q, o) in out.iter_mut().enumerate() {
            while z[k + 1] < q as f32 {
                k += 1;
            }
            let p = v[k];
            let dq = q as f32 - p as f32;
            *o = dq * dq + line[p];
        }
    }
    let mut f = vec![0.0f32; w * h];
    if w == 0 || h == 0 {
        return f;
    }
    // columns into a transposed buffer
    let mut cols = vec![0.0f32; w * h];
    cols.par_chunks_mut(h).enumerate().for_each(|(x, col)| {
        let line: Vec<f32> = (0..h).map(|y| if inside[y * w + x] { 0.0 } else { INF }).collect();
        pass(&line, col);
    });
    f.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let line: Vec<f32> = (0..w).map(|x| cols[x * h + y]).collect();
        pass(&line, row);
    });
    f
}

/// Smooth value noise in 0..1 on a grid of `cell` px (stands in for the kit's
/// cubic-resized uniform grid).
fn value_noise(x: f32, y: f32, cell: f32, seed: u32) -> f32 {
    let gx = x / cell;
    let gy = y / cell;
    let x0 = gx.floor();
    let y0 = gy.floor();
    let fx = gx - x0;
    let fy = gy - y0;
    let sx = fx * fx * (3.0 - 2.0 * fx);
    let sy = fy * fy * (3.0 - 2.0 * fy);
    let g = |i: f32, j: f32| unit(hash2(i as i32 as u32, j as i32 as u32, seed));
    let a = g(x0, y0) + (g(x0 + 1.0, y0) - g(x0, y0)) * sx;
    let b = g(x0, y0 + 1.0) + (g(x0 + 1.0, y0 + 1.0) - g(x0, y0 + 1.0)) * sx;
    a + (b - a) * sy
}

/// Pad `img` by `pad` px of transparency on every side.
pub fn pad(img: &RgbaImage, pad: u32) -> RgbaImage {
    if pad == 0 {
        return img.clone();
    }
    let (w, p) = (img.width() as usize, pad as usize);
    let ow = w + 2 * p;
    let mut out = RgbaImage::new(img.width() + 2 * pad, img.height() + 2 * pad);
    if w > 0 {
        for (y, row) in img.as_raw().chunks_exact(w * 4).enumerate() {
            let o = ((y + p) * ow + p) * 4;
            out.as_mut()[o..o + w * 4].copy_from_slice(row);
        }
    }
    out
}

/// bubble_lib.sticker(): dilate the silhouette by `width`, blur by `rough`,
/// roughen the edge with noise, fill it paper-white and lay the image on top.
/// `img` must already have at least width+rough+4 px of transparent padding.
/// `k` is texture px per layer px: the edge noise's 12 px cell is in layer px.
pub fn sticker(img: &mut RgbaImage, s: &Sticker, k: f32) {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let alpha: Vec<u8> = img.pixels().map(|p| p[3]).collect();
    let inside: Vec<bool> = alpha.iter().map(|&a| a > 127).collect();
    let d2 = edt(&inside, w, h);
    let r2 = s.width * s.width;
    let mut dil: Vec<f32> = d2.iter().map(|&d| if d <= r2 + 0.5 { 255.0 } else { 0.0 }).collect();
    blur(&mut dil, w, h, s.rough);
    let seed = 0x5717c3 ^ s.seed;
    use rayon::prelude::*;
    img.as_mut().par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
        for x in 0..w {
            let i = y * w + x;
            let n = value_noise(x as f32, y as f32, 12.0 * k, seed);
            let om = if dil[i] + (n - 0.5) * 127.5 > 127.5 { 255.0 } else { alpha[i] as f32 };
            // image over outline, straight alpha
            let p = &mut row[x * 4..x * 4 + 4];
            let sa = p[3] as f32 / 255.0;
            let da = om / 255.0;
            let oa = sa + da * (1.0 - sa);
            if oa <= 0.0 {
                continue;
            }
            for c in 0..3 {
                let v = (p[c] as f32 * sa + s.color[c] as f32 * da * (1.0 - sa)) / oa;
                p[c] = v.round().clamp(0.0, 255.0) as u8;
            }
            p[3] = (oa * 255.0).round() as u8;
        }
    });
}

pub fn premultiply(img: &RgbaImage) -> Vec<u8> {
    use rayon::prelude::*;
    let mut out = img.as_raw().clone();
    out.par_chunks_mut(1 << 16).for_each(|chunk| {
        for px in chunk.chunks_exact_mut(4) {
            let a = px[3] as u32;
            for c in 0..3 {
                px[c] = ((px[c] as u32 * a + 127) / 255) as u8;
            }
        }
    });
    out
}

/// Each level the 2x2 box average of the one above (odd edges repeat the
/// last row / column), down to 1x1. Rows of a level in parallel.
fn mip_chain(w: u32, h: u32, base: Vec<u8>, ch: usize) -> Vec<Level> {
    use rayon::prelude::*;
    let mut levels = vec![Level { w, h, data: base }];
    loop {
        let prev = levels.last().unwrap();
        if prev.w == 1 && prev.h == 1 {
            break;
        }
        let (pw, ph) = (prev.w as usize, prev.h as usize);
        let (nw, nh) = ((pw / 2).max(1), (ph / 2).max(1));
        let mut data = vec![0u8; nw * nh * ch];
        let src = &prev.data;
        let fill_row = |y: usize, row: &mut [u8]| {
            let (y0, y1) = ((2 * y).min(ph - 1), (2 * y + 1).min(ph - 1));
            let (r0, r1) = (&src[y0 * pw * ch..(y0 + 1) * pw * ch], &src[y1 * pw * ch..(y1 + 1) * pw * ch]);
            for x in 0..nw {
                let (x0, x1) = ((2 * x).min(pw - 1) * ch, (2 * x + 1).min(pw - 1) * ch);
                for c in 0..ch {
                    let acc = r0[x0 + c] as u32 + r0[x1 + c] as u32 + r1[x0 + c] as u32 + r1[x1 + c] as u32;
                    row[x * ch + c] = ((acc + 2) / 4) as u8;
                }
            }
        };
        if nw * nh >= 1 << 14 {
            data.par_chunks_mut(nw * ch).enumerate().for_each(|(y, row)| fill_row(y, row));
        } else {
            data.chunks_mut(nw * ch).enumerate().for_each(|(y, row)| fill_row(y, row));
        }
        levels.push(Level { w: nw as u32, h: nh as u32, data });
    }
    levels
}

/// Turn a straight-alpha image into a drawable texture. `origin`/`size` locate
/// the layer's own rectangle inside it; `shadow_sigma` (texture px) adds the
/// shadow mask.
pub fn make_tex(img: &RgbaImage, origin: [f32; 2], size: [f32; 2], shadow_sigma: Option<f32>) -> Tex {
    make_tex_glow(img, origin, size, shadow_sigma, None)
}

/// As make_tex, plus a glow mask blurred by `glow_sigma` texture px.
pub fn make_tex_glow(img: &RgbaImage, origin: [f32; 2], size: [f32; 2], shadow_sigma: Option<f32>, glow_sigma: Option<f32>) -> Tex {
    let (w, h) = img.dimensions();
    let mask = |sigma: f32| {
        let mut a: Vec<f32> = img.pixels().map(|p| p[3] as f32).collect();
        blur(&mut a, w as usize, h as usize, sigma);
        let base: Vec<u8> = a.iter().map(|v| v.round().clamp(0.0, 255.0) as u8).collect();
        mip_chain(w, h, base, 1)
    };
    Tex { w, h, origin, size, levels: mip_chain(w, h, premultiply(img), 4), shadow: shadow_sigma.map(mask), glow: glow_sigma.map(mask) }
}

/// Make the corners of the rect at `origin` (size `size`) transparent past a
/// rounded corner of radius r (antialiased), in place.
pub fn round_corners(img: &mut RgbaImage, origin: [f32; 2], size: [f32; 2], r: f32) {
    let r = r.min(size[0] / 2.0).min(size[1] / 2.0).max(0.0);
    if r <= 0.0 {
        return;
    }
    let (x0, y0, x1, y1) = (origin[0], origin[1], origin[0] + size[0], origin[1] + size[1]);
    for (x, y, p) in img.enumerate_pixels_mut() {
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        let cx = if px < x0 + r { x0 + r } else if px > x1 - r { x1 - r } else { continue };
        let cy = if py < y0 + r { y0 + r } else if py > y1 - r { y1 - r } else { continue };
        let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
        let k = (r + 0.5 - d).clamp(0.0, 1.0);
        p[3] = (p[3] as f32 * k).round() as u8;
    }
}

// ---------------------------------------------------------------------------
// shapes and text

pub fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let mut pb = tiny_skia::PathBuilder::new();
    if r <= 0.01 {
        return tiny_skia::Rect::from_xywh(x, y, w, h).map(tiny_skia::PathBuilder::from_rect);
    }
    let k = 0.5523 * r;
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

fn paint(c: Rgba) -> tiny_skia::Paint<'static> {
    let mut p = tiny_skia::Paint::default();
    p.set_color_rgba8(c[0], c[1], c[2], c[3]);
    p.anti_alias = true;
    p
}

/// Fill (and outline) a box shape onto the pixmap.
pub fn draw_box(pm: &mut tiny_skia::Pixmap, bx: &TextBox, x: f32, y: f32, w: f32, h: f32, seed: u32) {
    let path = if bx.torn {
        // kit.py strip(): points every 10 px, edges jittered ~1.2 px
        let mut pb = tiny_skia::PathBuilder::new();
        let n = (w / 10.0).ceil() as i32;
        pb.move_to(x, y + 4.0 + gauss(0, 0, seed) * 1.2);
        for i in 1..=n {
            let xx = (x + i as f32 * 10.0).min(x + w);
            pb.line_to(xx, y + 4.0 + gauss(i as u32, 0, seed) * 1.2);
        }
        for i in (0..=n).rev() {
            let xx = (x + i as f32 * 10.0).min(x + w);
            pb.line_to(xx, y + h - 4.0 + gauss(i as u32, 1, seed) * 1.2);
        }
        pb.close();
        pb.finish()
    } else {
        rounded_rect_path(x, y, w, h, bx.radius)
    };
    let Some(path) = path else { return };
    pm.fill_path(&path, &paint(bx.fill), tiny_skia::FillRule::Winding, tiny_skia::Transform::identity(), None);
    if let Some(oc) = bx.outline {
        if bx.outline_width > 0.0 && !bx.torn {
            // inset the stroke so it stays inside the box like PIL's
            let iw = bx.outline_width;
            if let Some(p2) = rounded_rect_path(x + iw / 2.0, y + iw / 2.0, w - iw, h - iw, (bx.radius - iw / 2.0).max(0.0)) {
                let stroke = tiny_skia::Stroke { width: iw, ..Default::default() };
                pm.stroke_path(&p2, &paint(oc), &stroke, tiny_skia::Transform::identity(), None);
            }
        }
    }
}

pub struct LaidLine<'a> {
    pub text: String,
    pub font: &'a ab_glyph::FontArc,
    pub px: f32,
    pub color: Rgba,
}

/// Scale so that `size` is the em size, like PIL's truetype(size).
pub fn px_scale(font: &ab_glyph::FontArc, size: f32) -> ab_glyph::PxScale {
    use ab_glyph::Font;
    let upem = font.units_per_em().unwrap_or(1000.0);
    ab_glyph::PxScale::from(size * font.height_unscaled() / upem)
}

pub fn text_width(font: &ab_glyph::FontArc, size: f32, s: &str) -> f32 {
    use ab_glyph::{Font, ScaleFont};
    let sf = font.as_scaled(px_scale(font, size));
    let mut w = 0.0;
    let mut prev = None;
    for ch in s.chars() {
        let id = sf.glyph_id(ch);
        if let Some(p) = prev {
            w += sf.kern(p, id);
        }
        w += sf.h_advance(id);
        prev = Some(id);
    }
    w
}

/// Draw one line with its left end at x and baseline at `baseline`.
pub fn draw_text(pm: &mut tiny_skia::Pixmap, font: &ab_glyph::FontArc, size: f32, color: Rgba, x: f32, baseline: f32, s: &str) {
    use ab_glyph::{Font, ScaleFont};
    let scale = px_scale(font, size);
    let sf = font.as_scaled(scale);
    let (pw, ph) = (pm.width() as i32, pm.height() as i32);
    let data = pm.data_mut();
    let mut pen = x;
    let mut prev = None;
    let ca = color[3] as f32 / 255.0;
    for ch in s.chars() {
        let id = sf.glyph_id(ch);
        if let Some(p) = prev {
            pen += sf.kern(p, id);
        }
        let g = id.with_scale_and_position(scale, ab_glyph::point(pen, baseline));
        pen += sf.h_advance(id);
        prev = Some(id);
        let Some(og) = font.outline_glyph(g) else { continue };
        let b = og.px_bounds();
        og.draw(|gx, gy, cov| {
            let px = b.min.x as i32 + gx as i32;
            let py = b.min.y as i32 + gy as i32;
            if px < 0 || py < 0 || px >= pw || py >= ph {
                return;
            }
            let a = (cov.clamp(0.0, 1.0) * ca).min(1.0);
            let i = (py as usize * pw as usize + px as usize) * 4;
            for c in 0..3 {
                let s = color[c] as f32 * a;
                data[i + c] = (s + data[i + c] as f32 * (1.0 - a)).round().min(255.0) as u8;
            }
            data[i + 3] = (a * 255.0 + data[i + 3] as f32 * (1.0 - a)).round().min(255.0) as u8;
        });
    }
}

/// tiny-skia pixmap (premultiplied) -> straight RgbaImage.
pub fn pixmap_to_image(pm: &tiny_skia::Pixmap) -> RgbaImage {
    let mut out = RgbaImage::new(pm.width(), pm.height());
    for (dst, src) in out.pixels_mut().zip(pm.pixels()) {
        let c = src.demultiply();
        *dst = image::Rgba([c.red(), c.green(), c.blue(), c.alpha()]);
    }
    out
}

/// "10000" -> "10,000"
pub fn thousands(v: i64) -> String {
    let s = v.abs().to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    if v < 0 {
        format!("-{out}")
    } else {
        out
    }
}
