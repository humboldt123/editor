//! Text layers: layout and drawing, with the extras the reel scenes use:
//! greedy word wrap, a typewriter reveal with a block caret, highlighter marks
//! swept behind a range of characters, and a speech-bubble wedge or thought
//! dots from the box toward a point (scripts/bubble.py, subliminal `_bubble`,
//! directions `bubble`/`thought_dots`, instconv `script_card`).

use crate::anim::{Track, Vec2};
use crate::assets::Assets;
use crate::raster::{self, Tex};
use crate::scene::{Layer, Rgba, TextSpec};
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};

fn is_false(b: &bool) -> bool {
    !*b
}
fn one() -> Track<f32> {
    Track::constant(1.0)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Caret {
    /// On/off cycles per second once typing is done (bubble.py: 1.25). 0 = steady.
    #[serde(default = "d_blink")]
    pub blink_hz: f32,
    /// Default: the text color.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::scene::de_opt_rgba")]
    pub color: Option<Rgba>,
    /// Blink while typing too (instconv's script card); otherwise it's solid until the text is out.
    #[serde(default, skip_serializing_if = "is_false")]
    pub blink_typing: bool,
    /// Gone once everything is typed instead of blinking on.
    #[serde(default, skip_serializing_if = "is_false")]
    pub hide_done: bool,
    /// Seconds after the typing ends that blinking starts (solid until then;
    /// the blink then starts "on").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay: Option<f32>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum RevealMode {
    #[default]
    Fade,
    Pop,
}
impl RevealMode {
    pub fn is_fade(&self) -> bool {
        *self == RevealMode::Fade
    }
}

/// `{"width": 4, "color": [0, 0, 0, 255]}`: glyph outline, px.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TextStroke {
    pub width: f32,
    #[serde(default = "d_stroke_col", deserialize_with = "crate::scene::de_rgba")]
    pub color: Rgba,
}
fn d_stroke_col() -> Rgba {
    [0, 0, 0, 255]
}
fn d_blink() -> f32 {
    1.25
}
impl Default for Caret {
    fn default() -> Self {
        Caret { blink_hz: 1.25, color: None, blink_typing: false, hide_done: false, delay: None }
    }
}

/// A highlighter swept left to right behind characters [a, b) of the text
/// (after `{value}`; line breaks count as one character).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Mark {
    /// [a, b): numbers, `"p.key"` params or expressions (`"[p.a, p.a + 4]"`).
    #[serde(serialize_with = "ser_range")]
    pub range: Track<Vec2>,
    /// 0 = nothing, 1 = the whole range.
    #[serde(default = "one")]
    pub progress: Track<f32>,
    #[serde(default = "d_mark", deserialize_with = "crate::scene::de_rgba")]
    pub color: Rgba,
}
impl Mark {
    pub fn new(a: usize, b: usize) -> Mark {
        Mark { range: Track::constant([a as f32, b as f32]), progress: one(), color: d_mark() }
    }
    /// The characters [a, b) at t, ordered (in the current expression scope).
    pub fn range_at(&self, t: f32) -> (usize, usize) {
        let r = self.range.eval(t).map(|x| if x.is_finite() { x.round().max(0.0) as usize } else { 0 });
        (r[0].min(r[1]), r[0].max(r[1]))
    }
}

/// A plain range stays `[a, b]` in whole numbers.
fn ser_range<S: serde::Serializer>(r: &Track<Vec2>, s: S) -> Result<S::Ok, S::Error> {
    let v = r.keys[0].v;
    if r.keys.len() == 1 && r.expr.is_none() && v.iter().all(|x| x.fract() == 0.0 && *x >= 0.0) {
        return [v[0] as u64, v[1] as u64].serialize(s);
    }
    r.serialize(s)
}

fn d_mark() -> Rgba {
    [255, 226, 64, 255]
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum TailKind {
    /// A speech-bubble wedge.
    #[default]
    Wedge,
    /// Three shrinking thought circles.
    Dots,
}

/// Drawn in the box's fill and outline. Points are the layer's own px,
/// measured from the box's top-left corner.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Tail {
    /// Where it points: the wedge's tip at full progress; the dots run 72% of the way.
    pub to: Vec2,
    #[serde(default)]
    pub kind: TailKind,
    /// Wedge base width (default 88) or the biggest dot's diameter (default 60).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f32>,
    /// Where it leaves the box. Default: 40% of the way from the box's center
    /// toward `to`, 4 px inside the bottom (or top) edge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<Vec2>,
    /// The wedge grows toward `to`; dots appear one at each third.
    #[serde(default = "one")]
    pub progress: Track<f32>,
    /// The box corner `to` and `root` are measured from (x right, y down), so
    /// a tail stays put however long the text gets.
    #[serde(default, skip_serializing_if = "Corner::is_top_left")]
    pub from: Corner,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Corner {
    #[default]
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}
impl Corner {
    pub const ALL: [Corner; 4] = [Corner::TopLeft, Corner::TopRight, Corner::BottomLeft, Corner::BottomRight];
    pub fn is_top_left(&self) -> bool {
        *self == Corner::TopLeft
    }
    pub fn label(&self) -> &'static str {
        match self {
            Corner::TopLeft => "top-left",
            Corner::TopRight => "top-right",
            Corner::BottomLeft => "bottom-left",
            Corner::BottomRight => "bottom-right",
        }
    }
    /// The corner of a w x h box, in px from its top-left.
    pub fn origin(&self, w: f32, h: f32) -> Vec2 {
        match self {
            Corner::TopLeft => [0.0, 0.0],
            Corner::TopRight => [w, 0.0],
            Corner::BottomLeft => [0.0, h],
            Corner::BottomRight => [w, h],
        }
    }
}

/// The time-varying part of a text texture's key (empty for plain text).
pub fn key_state(s: &TextSpec, t: f32) -> String {
    let mut k = String::new();
    if let Some(r) = &s.reveal {
        let n = r.eval(t).max(0.0);
        let total = full_len(s, t) as f32;
        k += &format!("|r{}", (n.min(total) * 32.0).round() as i64);
        if let Some(c) = &s.caret {
            k += if caret_on(c, n, total, t, typed_at(s, total, t)) { "|c1" } else { "|c0" };
        }
    } else if let Some(c) = &s.caret {
        k += if caret_on(c, f32::MAX, 0.0, t, None) { "|c1" } else { "|c0" };
    }
    for m in &s.marks {
        k += &format!("|m{}", (m.progress.eval(t).clamp(0.0, 1.0) * 512.0).round() as i32);
        if m.range.has_expr() || m.range.is_animated() {
            k += &format!("{:?}", m.range_at(t));
        }
    }
    if let Some(tl) = &s.tail {
        k += &format!("|tl{}", (tl.progress.eval(t).clamp(0.0, 1.0) * 256.0).round() as i32);
    }
    k
}

/// When the typewriter finished (reveal first reached the full length), if it has by t.
fn typed_at(s: &TextSpec, total: f32, t: f32) -> Option<f32> {
    let r = s.reveal.as_ref()?;
    if r.eval(t) < total {
        return None;
    }
    // reveal only grows: bisect back to where it got there
    let (mut lo, mut hi) = (t - 600.0, t);
    if r.eval(lo) >= total {
        return Some(lo);
    }
    for _ in 0..40 {
        let m = 0.5 * (lo + hi);
        if r.eval(m) >= total {
            hi = m;
        } else {
            lo = m;
        }
    }
    Some(hi)
}

fn caret_on(c: &Caret, n: f32, total: f32, t: f32, done_at: Option<f32>) -> bool {
    let phase = match (c.delay, done_at) {
        (Some(d), Some(t0)) if n >= total => {
            if t < t0 + d {
                return !c.hide_done;
            }
            t - t0 - d
        }
        _ => t,
    };
    let blink = c.blink_hz <= 0.0 || ((phase * c.blink_hz * 2.0).floor() as i64).rem_euclid(2) == 0;
    if n < total {
        !c.blink_typing || blink
    } else {
        !c.hide_done && blink
    }
}

/// Characters in the text (line breaks count as one).
/// Characters the typewriter counts (line breaks are one each).
pub fn full_len(s: &TextSpec, t: f32) -> usize {
    let (text, lines) = Assets::text_at(s, t);
    if s.lines.is_empty() {
        text.chars().count()
    } else {
        lines.iter().map(|l| l.chars().count() + 1).sum::<usize>().saturating_sub(1)
    }
}

/// Greedy wrap: (line, char offset of its start in `s`).
pub fn wrap(s: &str, font: &ab_glyph::FontArc, size: f32, width: Option<f32>) -> Vec<(String, usize)> {
    let Some(w) = width else { return vec![(s.to_string(), 0)] };
    let mut out = vec![];
    let mut cur = String::new();
    let mut cur_start = 0;
    let mut pos = 0;
    for (i, wd) in s.split(' ').enumerate() {
        if i == 0 {
            cur = wd.to_string();
        } else {
            let cand = format!("{cur} {wd}");
            if !cur.trim().is_empty() && !wd.is_empty() && raster::text_width(font, size, &cand) > w {
                out.push((std::mem::take(&mut cur), cur_start));
                cur = wd.to_string();
                cur_start = pos;
            } else {
                cur = cand;
            }
        }
        pos += wd.chars().count() + 1;
    }
    out.push((cur, cur_start));
    out
}

/// x of character position k (fractional = part of the way across char floor(k)).
fn x_at(font: &ab_glyph::FontArc, size: f32, s: &str, k: f32) -> f32 {
    let n = s.chars().count();
    let k = k.clamp(0.0, n as f32);
    let i = k.floor() as usize;
    let pre: String = s.chars().take(i).collect();
    let a = raster::text_width(font, size, &pre);
    if i >= n || k == i as f32 {
        return a;
    }
    let pre1: String = s.chars().take(i + 1).collect();
    a + (raster::text_width(font, size, &pre1) - a) * (k - i as f32)
}

/// Rasterize a line glyph by glyph: f(char index, px, py, coverage).
/// `whole_px`: advances rounded to whole px, as PIL/FreeType lay text out.
pub(crate) fn glyph_cover(font: &ab_glyph::FontArc, size: f32, x: f32, baseline: f32, s: &str, whole_px: bool, mut f: impl FnMut(usize, i32, i32, f32)) {
    use ab_glyph::{Font, ScaleFont};
    let scale = raster::px_scale(font, size);
    let sf = font.as_scaled(scale);
    let mut pen = x;
    let mut prev = None;
    for (ci, ch) in s.chars().enumerate() {
        let id = sf.glyph_id(ch);
        let r = |v: f32| if whole_px { v.round() } else { v };
        if let Some(p) = prev {
            pen += r(sf.kern(p, id));
        }
        let g = id.with_scale_and_position(scale, ab_glyph::point(pen, baseline));
        pen += r(sf.h_advance(id));
        prev = Some(id);
        let Some(og) = font.outline_glyph(g) else { continue };
        let b = og.px_bounds();
        og.draw(|gx, gy, cov| f(ci, b.min.x as i32 + gx as i32, b.min.y as i32 + gy as i32, cov.clamp(0.0, 1.0)));
    }
}

/// Like raster::draw_text (premultiplied "over"), with a per-character alpha.
fn draw_chars(pm: &mut tiny_skia::Pixmap, font: &ab_glyph::FontArc, size: f32, color: Rgba, x: f32, baseline: f32, s: &str, alpha: impl Fn(usize) -> f32) {
    let (pw, ph) = (pm.width() as i32, pm.height() as i32);
    let data = pm.data_mut();
    let ca = color[3] as f32 / 255.0;
    glyph_cover(font, size, x, baseline, s, false, |ci, px, py, cov| {
        let k = alpha(ci);
        if k <= 0.0 || px < 0 || py < 0 || px >= pw || py >= ph {
            return;
        }
        let a = (cov * ca * k).min(1.0);
        let i = (py as usize * pw as usize + px as usize) * 4;
        for c in 0..3 {
            data[i + c] = (color[c] as f32 * a + data[i + c] as f32 * (1.0 - a)).round().min(255.0) as u8;
        }
        data[i + 3] = (a * 255.0 + data[i + 3] as f32 * (1.0 - a)).round().min(255.0) as u8;
    });
}

/// Grow a coverage mask by r px (a round brush, antialiased edge).
fn dilate(cov: &[f32], w: usize, h: usize, r: f32) -> Vec<f32> {
    use rayon::prelude::*;
    let ri = r.ceil() as i64 + 1;
    let offs: Vec<(i64, i64, f32)> = (-ri..=ri)
        .flat_map(|dy| (-ri..=ri).map(move |dx| (dx, dy)))
        .filter_map(|(dx, dy)| {
            let k = (r + 0.5 - ((dx * dx + dy * dy) as f32).sqrt()).clamp(0.0, 1.0);
            (k > 0.0).then_some((dx, dy, k))
        })
        .collect();
    let mut out = vec![0f32; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (x, o) in row.iter_mut().enumerate() {
            let mut m = 0f32;
            for &(dx, dy, k) in &offs {
                let (sx, sy) = (x as i64 + dx, y as i64 + dy);
                if sx >= 0 && sy >= 0 && (sx as usize) < w && (sy as usize) < h {
                    m = m.max(cov[sy as usize * w + sx as usize] * k);
                }
            }
            *o = m;
        }
    });
    out
}

fn fill_rect(pm: &mut tiny_skia::Pixmap, x0: f32, y0: f32, x1: f32, y1: f32, c: Rgba) {
    if let Some(r) = tiny_skia::Rect::from_ltrb(x0, y0, x1, y1) {
        let mut p = tiny_skia::Paint::default();
        p.set_color_rgba8(c[0], c[1], c[2], c[3]);
        p.anti_alias = true;
        pm.fill_rect(r, &p, tiny_skia::Transform::identity(), None);
    }
}

struct Run {
    text: String,
    /// Char offset of the line's start in the whole text.
    start: usize,
    font: ab_glyph::FontArc,
    size: f32,
    color: Rgba,
}

enum TailShape {
    Wedge { base: [Vec2; 2], tip: Vec2 },
    Dots(Vec<(Vec2, f32)>),
}

fn tail_shape(tl: &Tail, w: f32, h: f32, p: f32) -> Option<TailShape> {
    let o = tl.from.origin(w, h);
    let to = [tl.to[0] + o[0], tl.to[1] + o[1]];
    let below = to[1] >= h / 2.0;
    let root = tl.root.map(|r| [r[0] + o[0], r[1] + o[1]]).unwrap_or([w / 2.0 + (to[0] - w / 2.0) * 0.4, if below { h - 4.0 } else { 4.0 }]);
    match tl.kind {
        TailKind::Wedge => {
            if p <= 0.0 {
                return None;
            }
            let hw = tl.width.unwrap_or(88.0) / 2.0;
            // the base sits inside the box so the fill covers its edge
            let by = root[1] + if below { -10.0 } else { 10.0 };
            let tip = [root[0] + (to[0] - root[0]) * p, root[1] + (to[1] - root[1]) * p];
            Some(TailShape::Wedge { base: [[root[0] - hw, by], [root[0] + hw, by]], tip })
        }
        TailKind::Dots => {
            let r0 = tl.width.unwrap_or(60.0) / 2.0;
            let dots: Vec<(Vec2, f32)> = [1.0, 2.0 / 3.0, 0.4]
                .iter()
                .enumerate()
                .take_while(|(i, _)| p >= (*i as f32 + 1.0) / 3.0 - 1e-4)
                .map(|(i, k)| {
                    let f = 0.18 + i as f32 * 0.27;
                    ([root[0] + (to[0] - root[0]) * f, root[1] + (to[1] - root[1]) * f], r0 * k)
                })
                .collect();
            Some(TailShape::Dots(dots))
        }
    }
}

/// Build a text layer's texture at time t.
pub fn build(assets: &Assets, layer: &Layer, s: &TextSpec, t: f32) -> Result<Tex> {
    let s = &s.resolved(t);
    use ab_glyph::{Font, ScaleFont};
    let (text, lines_text) = Assets::text_at(s, t);
    // paragraphs, each with its style, then wrapped into runs
    let mut paras: Vec<(String, ab_glyph::FontArc, f32, Rgba)> = vec![];
    if s.lines.is_empty() {
        let f = assets.font(&s.font)?;
        for ln in text.split('\n') {
            paras.push((ln.to_string(), f.clone(), s.size_px(), s.color));
        }
    } else {
        for (l, txt) in s.lines.iter().zip(lines_text) {
            let f = assets.font(l.font.as_deref().unwrap_or(&s.font))?;
            paras.push((txt, f, l.size.unwrap_or(s.size_px()), l.color.unwrap_or(s.color)));
        }
    }
    let mut runs = vec![];
    let mut off = 0;
    for (txt, font, size, color) in paras {
        for (line, st) in wrap(&txt, &font, size, s.wrap) {
            runs.push(Run { text: line, start: off + st, font: font.clone(), size, color });
        }
        off += txt.chars().count() + 1;
    }
    let total = off.saturating_sub(1) as f32;

    let mut tw: f32 = 0.0;
    let mut th = 0.0;
    let mut baselines = vec![];
    for (i, l) in runs.iter().enumerate() {
        tw = tw.max(raster::text_width(&l.font, l.size, &l.text));
        let sf = l.font.as_scaled(raster::px_scale(&l.font, l.size));
        let adv = if i == 0 { 0.0 } else { l.size * s.line_height };
        th += adv;
        baselines.push(th + sf.ascent());
        if i == runs.len() - 1 {
            th += sf.ascent() - sf.descent();
        }
    }
    // the box's lines are measured from the first line's top
    let (pad, minsz) = match &s.bx {
        Some(b) => (b.pad, b.min_size.unwrap_or([0.0, 0.0])),
        None => ([4.0, 2.0], [0.0, 0.0]),
    };
    let w = (tw + 2.0 * pad[0]).max(minsz[0]).ceil();
    let h = (th + 2.0 * pad[1]).max(minsz[1]).ceil();

    // room for the tail outside the box
    let ow = s.bx.as_ref().filter(|b| b.outline.is_some()).map_or(0.0, |b| b.outline_width);
    let tail = s.tail.as_ref().and_then(|tl| tail_shape(tl, w, h, tl.progress.eval(t).clamp(0.0, 1.0)));
    let (mut x0, mut y0, mut x1, mut y1) = (0.0f32, 0.0f32, w, h);
    let mut grow = |p: Vec2, r: f32| {
        x0 = x0.min(p[0] - r);
        y0 = y0.min(p[1] - r);
        x1 = x1.max(p[0] + r);
        y1 = y1.max(p[1] + r);
    };
    match &tail {
        Some(TailShape::Wedge { base, tip }) => {
            for p in base.iter().chain([tip]) {
                grow(*p, ow + 3.0);
            }
        }
        Some(TailShape::Dots(d)) => {
            for (c, r) in d {
                grow(*c, r + ow + 3.0);
            }
        }
        None => {}
    }
    // room for the glyph outline
    let sw = s.stroke.as_ref().map_or(0.0, |k| k.width.max(0.0));
    if sw > 0.0 {
        x0 = x0.min(pad[0] - sw - 1.0);
        y0 = y0.min(-sw - 1.0);
        x1 = x1.max(w - pad[0] + sw + 1.0);
        y1 = y1.max(h + sw + 1.0);
    }
    let (ox, oy) = ((-x0).ceil(), (-y0).ceil());
    let mut pm = tiny_skia::Pixmap::new((x1 + ox).ceil() as u32, (y1 + oy).ceil() as u32).ok_or_else(|| anyhow!("empty text"))?;
    if let Some(b) = &s.bx {
        raster::draw_box(&mut pm, b, ox, oy, w, h, (text.len() as u32).wrapping_mul(2654435761));
    }
    if let (Some(shape), Some(b)) = (&tail, &s.bx) {
        draw_tail(&mut pm, shape, b, ox, oy, w, h);
    }
    // vertically centre the text block when min_size makes the box taller
    let ty = oy + if s.bx.as_ref().and_then(|b| b.min_size).is_some() { pad[1] } else { (h - th) / 2.0 };
    let tx = ox + pad[0];
    let top = |l: &Run, b: f32| ty + b - l.font.as_scaled(raster::px_scale(&l.font, l.size)).ascent();

    for m in &s.marks {
        let (a, b) = m.range_at(t);
        let mut done = m.progress.eval(t).clamp(0.0, 1.0) * (b - a) as f32;
        for (l, &bl) in runs.iter().zip(&baselines) {
            let n = l.text.chars().count();
            let (s0, s1) = (a.max(l.start), b.min(l.start + n));
            if s1 > s0 && done > 0.0 {
                let k = ((s1 - s0) as f32).min(done);
                done -= k;
                let xa = tx + x_at(&l.font, l.size, &l.text, (s0 - l.start) as f32);
                let xb = tx + x_at(&l.font, l.size, &l.text, (s0 - l.start) as f32 + k);
                let yt = top(l, bl);
                fill_rect(&mut pm, xa - 6.0, yt + l.size * 0.1, xb + 6.0, yt + l.size * 1.08, m.color);
            }
        }
    }

    let n = s.reveal.as_ref().map_or(f32::MAX, |r| r.eval(t).max(0.0));
    let pop = s.reveal_mode == RevealMode::Pop;
    let shown = |start: f32, ci: usize| {
        let k = n - (start + ci as f32);
        if pop {
            if k >= 1.0 - 1e-4 {
                1.0
            } else {
                0.0
            }
        } else {
            k.clamp(0.0, 1.0)
        }
    };
    if let Some(st) = s.stroke.as_ref().filter(|k| k.width > 0.0) {
        // the glyphs' coverage, grown by the stroke width, painted under them
        let (pw, ph) = (pm.width() as usize, pm.height() as usize);
        let mut cov = vec![0f32; pw * ph];
        for (l, &bl) in runs.iter().zip(&baselines) {
            let start = l.start as f32;
            glyph_cover(&l.font, l.size, tx, ty + bl, &l.text, false, |ci, px, py, c| {
                if px >= 0 && py >= 0 && (px as usize) < pw && (py as usize) < ph {
                    let v = &mut cov[py as usize * pw + px as usize];
                    *v = (*v + c * shown(start, ci)).min(1.0);
                }
            });
        }
        let grown = dilate(&cov, pw, ph, st.width);
        let ca = st.color[3] as f32 / 255.0;
        let data = pm.data_mut();
        for (i, g) in grown.iter().enumerate() {
            let a = (g * ca).min(1.0);
            if a <= 0.0 {
                continue;
            }
            for c in 0..3 {
                data[i * 4 + c] = (st.color[c] as f32 * a + data[i * 4 + c] as f32 * (1.0 - a)).round().min(255.0) as u8;
            }
            data[i * 4 + 3] = (a * 255.0 + data[i * 4 + 3] as f32 * (1.0 - a)).round().min(255.0) as u8;
        }
    }
    for (l, &bl) in runs.iter().zip(&baselines) {
        let start = l.start as f32;
        draw_chars(&mut pm, &l.font, l.size, l.color, tx, ty + bl, &l.text, |ci| shown(start, ci));
    }
    if let Some(c) = &s.caret {
        if caret_on(c, n, total, t, typed_at(s, total, t)) && !runs.is_empty() {
            let cur = n.floor().min(total) as usize;
            let i = runs.iter().rposition(|l| l.start <= cur).unwrap_or(0);
            let l = &runs[i];
            let x = tx + x_at(&l.font, l.size, &l.text, cur.saturating_sub(l.start) as f32);
            let yt = top(l, baselines[i]);
            fill_rect(&mut pm, x + 4.0, yt + l.size * 0.12, x + l.size * 0.45, yt + l.size * 1.02, c.color.unwrap_or(l.color));
        }
    }
    Ok(Assets::finish(layer, raster::pixmap_to_image(&pm), [ox, oy], [w, h]))
}

fn draw_tail(pm: &mut tiny_skia::Pixmap, shape: &TailShape, b: &crate::scene::TextBox, ox: f32, oy: f32, w: f32, h: f32) {
    let mut fill = tiny_skia::Paint::default();
    fill.set_color_rgba8(b.fill[0], b.fill[1], b.fill[2], b.fill[3]);
    fill.anti_alias = true;
    let mut ink = tiny_skia::Paint::default();
    let oc = b.outline.filter(|_| b.outline_width > 0.0);
    if let Some(c) = oc {
        ink.set_color_rgba8(c[0], c[1], c[2], c[3]);
    }
    ink.anti_alias = true;
    let stroke = tiny_skia::Stroke { width: b.outline_width, line_join: tiny_skia::LineJoin::Round, ..Default::default() };
    let id = tiny_skia::Transform::identity();
    match shape {
        TailShape::Wedge { base, tip } => {
            let mut pb = tiny_skia::PathBuilder::new();
            pb.move_to(base[0][0] + ox, base[0][1] + oy);
            pb.line_to(tip[0] + ox, tip[1] + oy);
            pb.line_to(base[1][0] + ox, base[1][1] + oy);
            pb.close();
            let Some(tri) = pb.finish() else { return };
            pm.fill_path(&tri, &fill, tiny_skia::FillRule::Winding, id, None);
            if oc.is_some() {
                // the two slanted edges, kept off the box's inside
                let mut pb = tiny_skia::PathBuilder::new();
                pb.move_to(base[0][0] + ox, base[0][1] + oy);
                pb.line_to(tip[0] + ox, tip[1] + oy);
                pb.line_to(base[1][0] + ox, base[1][1] + oy);
                let Some(edges) = pb.finish() else { return };
                let iw = b.outline_width;
                let mut mask = tiny_skia::Mask::new(pm.width(), pm.height()).unwrap();
                let mut pb = tiny_skia::PathBuilder::new();
                pb.push_rect(tiny_skia::Rect::from_xywh(0.0, 0.0, pm.width() as f32, pm.height() as f32).unwrap());
                if let Some(inner) = raster::rounded_rect_path(ox + iw, oy + iw, w - 2.0 * iw, h - 2.0 * iw, (b.radius - iw).max(0.0)) {
                    pb.push_path(&inner);
                }
                if let Some(clip) = pb.finish() {
                    mask.fill_path(&clip, tiny_skia::FillRule::EvenOdd, true, id);
                    pm.stroke_path(&edges, &ink, &stroke, id, Some(&mask));
                }
            }
        }
        TailShape::Dots(dots) => {
            for (c, r) in dots {
                let Some(circle) = tiny_skia::PathBuilder::from_circle(c[0] + ox, c[1] + oy, *r) else { continue };
                pm.fill_path(&circle, &fill, tiny_skia::FillRule::Winding, id, None);
                if oc.is_some() {
                    pm.stroke_path(&circle, &ink, &stroke, id, None);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn caret_blinks_after_typing() {
        let c = Caret::default();
        assert!(caret_on(&c, 3.0, 10.0, 0.5, None)); // solid while typing
        assert!(caret_on(&c, 10.0, 10.0, 0.1, None));
        assert!(!caret_on(&c, 10.0, 10.0, 0.5, None)); // 1.25 Hz: off from 0.4 s
        let hide = Caret { hide_done: true, ..Caret::default() };
        assert!(!caret_on(&hide, 10.0, 10.0, 0.1, None));
        // delay: solid for 1 s after typing ends at 2 s, then blinks starting on
        let d = Caret { delay: Some(1.0), ..Caret::default() };
        assert!(caret_on(&d, 10.0, 10.0, 2.5, Some(2.0)));
        assert!(caret_on(&d, 10.0, 10.0, 2.9, Some(2.0)));
        assert!(caret_on(&d, 10.0, 10.0, 3.1, Some(2.0)));
        assert!(!caret_on(&d, 10.0, 10.0, 3.5, Some(2.0)));
    }

    #[test]
    fn tail_from_a_corner() {
        let tl: Tail = serde_json::from_str(r#"{"to": [-44, 42], "root": [-92, -4], "from": "bottom_right", "width": 56}"#).unwrap();
        let Some(TailShape::Wedge { base, tip }) = tail_shape(&tl, 300.0, 100.0, 1.0) else { panic!() };
        assert_eq!(tip, [256.0, 142.0]);
        assert_eq!(base, [[180.0, 86.0], [236.0, 86.0]]);
        // top-left (the default) is unchanged
        let tl: Tail = serde_json::from_str(r#"{"to": [50, 142], "root": [88, 96]}"#).unwrap();
        assert!(serde_json::to_string(&tl).unwrap().find("from").is_none());
        let Some(TailShape::Wedge { tip, .. }) = tail_shape(&tl, 300.0, 100.0, 1.0) else { panic!() };
        assert_eq!(tip, [50.0, 142.0]);
    }
}
