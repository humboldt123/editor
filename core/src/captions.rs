//! Word-timed captions, ported from draft_reel.py `groups()` / `cap()` (and
//! talking_head/edit.py): words gather into lines of up to `max_chars`
//! characters, broken after . ? !; a line grows word by word as each is
//! spoken. A new line rises `rise_px` and fades in over `fade_line` s; each
//! added word fades in over `fade_word` s. The box is a dark rectangle with a
//! translucent white edge, centered on the layer's position (draft_reel puts
//! it at x 540, y 1580). `clears` are times the line goes away (pockets with
//! no voice); `breaks` are times a new line must start (row starts).

use crate::anim::Vec2;
use crate::assets::Assets;
use crate::raster::{self, Tex};
use crate::scene::{Layer, Rgba, Scene, WordsRef};
use crate::words::Word;
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum WordsTag {
    /// The scene's own `words` (the editor's live copy while it's open).
    #[default]
    Scene,
}

/// `"scene"` or `{"path": …, "offset": …}`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum CaptionWords {
    Tag(WordsTag),
    File(WordsRef),
}
impl Default for CaptionWords {
    fn default() -> Self {
        CaptionWords::Tag(WordsTag::Scene)
    }
}
impl PartialEq for WordsRef {
    fn eq(&self, o: &Self) -> bool {
        self.path == o.path && self.offset == o.offset
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CaptionsSpec {
    #[serde(default)]
    pub words: CaptionWords,
    /// A line takes words while it stays this many characters or fewer.
    #[serde(default = "d_max")]
    pub max_chars: usize,
    #[serde(default = "d_font")]
    pub font: String,
    #[serde(default = "d_size")]
    pub size: f32,
    #[serde(default = "d_color", deserialize_with = "crate::scene::de_rgba")]
    pub color: Rgba,
    #[serde(default = "d_fill", deserialize_with = "crate::scene::de_rgba")]
    pub fill: Rgba,
    /// Drawn over the box's outer edge as is (not blended onto the fill), like PIL's outline.
    #[serde(default = "d_outline")]
    pub outline: Option<Rgba>,
    #[serde(default = "d_ow")]
    pub outline_width: f32,
    #[serde(default)]
    pub radius: f32,
    /// Left, top, right, bottom, around the text's ink.
    #[serde(default = "d_pad")]
    pub pad: [f32; 4],
    #[serde(default = "d_rise")]
    pub rise_px: f32,
    #[serde(default = "d_fade_line")]
    pub fade_line: f32,
    #[serde(default = "d_fade_word")]
    pub fade_word: f32,
    /// Words show this much before they're spoken.
    #[serde(default = "d_lead")]
    pub lead: f32,
    /// Scene times the line clears.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clears: Vec<f32>,
    /// Scene times a new line starts: the first word at or after each starts
    /// one, whatever the line held (draft_reel and edit.py caption each row
    /// on its own, so a row's first word never joins the last row's line).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub breaks: Vec<f32>,
    /// Text colour per speaker (words' `speaker`), e.g. {"vish": [255, 214, 64, 255],
    /// "eve": [255, 150, 200, 255]}; unlisted or unnamed speakers use `color`.
    /// A change of speaker always starts a new line.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub speakers: HashMap<String, Rgba>,
}
fn d_max() -> usize {
    22
}
fn d_font() -> String {
    "serif".into()
}
fn d_size() -> f32 {
    70.0
}
fn d_color() -> Rgba {
    [250, 250, 248, 255]
}
fn d_fill() -> Rgba {
    [20, 20, 22, 255]
}
fn d_outline() -> Option<Rgba> {
    Some([255, 255, 255, 80])
}
fn d_ow() -> f32 {
    2.0
}
fn d_pad() -> [f32; 4] {
    [22.0, 16.0, 22.0, 22.0]
}
fn d_rise() -> f32 {
    10.0
}
fn d_fade_line() -> f32 {
    0.13
}
fn d_fade_word() -> f32 {
    0.1
}
fn d_lead() -> f32 {
    0.02
}
impl Default for CaptionsSpec {
    fn default() -> Self {
        serde_json::from_str("{}").unwrap()
    }
}

/// draft_reel.smart_quotes: straight quotes to curly ones.
pub fn smart_quotes(s: &str) -> String {
    if !s.contains('"') && !s.contains('\'') {
        return s.to_string();
    }
    let c: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len() + 8);
    for (i, &ch) in c.iter().enumerate() {
        let prev = if i > 0 { Some(c[i - 1]) } else { None };
        let next = c.get(i + 1).copied();
        let open = prev.map_or(true, |p| " \t\n\r([{\u{2014}\u{2013}-".contains(p));
        match ch {
            '"' => out.push(if open { '\u{201c}' } else { '\u{201d}' }),
            '\'' => {
                let apos = prev.map_or(false, |p| p.is_alphanumeric()) && next.map_or(true, |n| n.is_alphanumeric() || " .,;:?!\u{2014}-\")]}\u{201d}".contains(n));
                out.push(if apos || !open { '\u{2019}' } else { '\u{2018}' });
            }
            _ => out.push(ch),
        }
    }
    out
}

/// draft_reel.groups: (time, line so far) each time a word lands.
pub fn groups(wt: &[(f32, String)], max_chars: usize) -> Vec<(f32, String)> {
    let mut ev = vec![];
    let mut cur: Vec<&str> = vec![];
    for (t, w) in wt {
        if !cur.is_empty() {
            let len: usize = cur.iter().map(|x| x.chars().count() + 1).sum::<usize>() + w.chars().count();
            if len > max_chars {
                cur.clear();
            }
        }
        cur.push(w);
        ev.push((*t, cur.join(" ")));
        let end = w.trim_end_matches(|c| "\u{201d}\u{2019}'\")".contains(c)).chars().last();
        if matches!(end, Some('.' | '?' | '!')) {
            cur.clear();
        }
    }
    ev
}

/// Every caption event: (time, the line from then on; "" = cleared). Words
/// are captioned in runs split at `breaks`, each like a Python row: quotes
/// paired over the run's words joined, lines grouped from scratch.
pub fn events(words: &[Word], spec: &CaptionsSpec) -> Vec<(f32, String)> {
    let ws: Vec<&Word> = words.iter().filter(|w| !w.w.trim().is_empty()).collect();
    let mut breaks = spec.breaks.clone();
    breaks.sort_by(f32::total_cmp);
    // which run a word is in: how many breaks are at or before it (a break is a
    // row's first word time, rounded, so it counts from a millisecond early)
    let run = |w: &Word| breaks.partition_point(|&b| b <= w.s + 1e-3);
    let mut ev = vec![];
    let mut i = 0;
    while i < ws.len() {
        let r = run(ws[i]);
        let sp = &ws[i].speaker;
        let j = i + ws[i..].iter().take_while(|w| run(w) == r && &w.speaker == sp).count();
        let seg = &ws[i..j];
        let joined = seg.iter().map(|w| w.w.trim()).collect::<Vec<_>>().join(" ");
        let sq = smart_quotes(&joined);
        let sq: Vec<&str> = sq.split_whitespace().collect();
        let wt: Vec<(f32, String)> = seg.iter().enumerate().map(|(k, w)| (w.s, if sq.len() == seg.len() { sq[k].to_string() } else { smart_quotes(w.w.trim()) })).collect();
        ev.extend(groups(&wt, spec.max_chars.max(1)));
        i = j;
    }
    ev.extend(spec.clears.iter().map(|&t| (t, String::new())));
    ev.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    ev
}

/// The speaker of the line showing at t: lines never span speakers, so it's
/// the speaker of the last word that has landed by then.
pub fn speaker_at<'a>(words: &'a [Word], spec: &CaptionsSpec, t: f32) -> Option<&'a str> {
    let tt = t + spec.lead + 1e-4;
    words.iter().filter(|w| !w.w.trim().is_empty() && w.s <= tt).max_by(|a, b| a.s.total_cmp(&b.s)).and_then(|w| w.speaker.as_deref())
}

/// What a captions layer shows at one time.
#[derive(Clone, Debug, PartialEq)]
pub struct CapState {
    pub text: String,
    /// Characters already settled before the newest word (0 on a fresh line).
    pub prev: usize,
    /// The newest word's alpha (255 on a fresh line).
    pub word_alpha: u8,
    /// Line fade-in, 0..1, applied as opacity.
    pub line: f32,
    /// Rise offset, px down.
    pub dy: f32,
}

fn ease(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    1.0 - (1.0 - x).powi(3)
}

pub fn state(ev: &[(f32, String)], spec: &CaptionsSpec, t: f32) -> Option<CapState> {
    let tt = t + spec.lead;
    // bisect_right(ts, T + lead) - 1; the epsilon stands in for Python's f64 sums
    let idx = ev.partition_point(|e| e.0 <= tt + 1e-4).checked_sub(1)?;
    let (t0, text) = &ev[idx];
    if text.is_empty() {
        return None;
    }
    let prev = if idx > 0 { ev[idx - 1].1.as_str() } else { "" };
    let prev = if !prev.is_empty() && text.starts_with(prev) && text[prev.len()..].starts_with(' ') { prev } else { "" };
    let age = (tt - t0).max(0.0);
    let (word_alpha, line) = if prev.is_empty() {
        (255, if age < spec.fade_line { ease(age / spec.fade_line.max(1e-6)) } else { 1.0 })
    } else {
        ((255.0 * ease(age / spec.fade_word.max(1e-6))) as u8, 1.0)
    };
    // draft_reel rounds the fade to 1/1000 and the rise to whole px
    let dy = (spec.rise_px * (1.0 - line)).trunc();
    let line = (line * 1000.0).round() / 1000.0;
    Some(CapState { text: text.clone(), prev: prev.chars().count(), word_alpha, line, dy })
}

/// Caption words: files (cached by modification time) and the editor's live scene words.
#[derive(Default)]
pub struct Cache {
    files: Mutex<HashMap<(PathBuf, u32), (Option<std::time::SystemTime>, Arc<Vec<Word>>)>>,
    scene_live: Option<Arc<Vec<Word>>>,
}
impl Cache {
    /// The editor hands over its in-memory words (scene time) so captions
    /// that read the scene's words follow edits before they're saved.
    /// Returns true when they changed.
    pub fn set_scene_words(&mut self, words: &[Word]) -> bool {
        if self.scene_live.as_deref().map_or(false, |w| w.as_slice() == words) {
            return false;
        }
        self.scene_live = Some(Arc::new(words.to_vec()));
        true
    }
    fn file(&self, path: PathBuf, offset: f32) -> Result<Arc<Vec<Word>>> {
        let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        let key = (path, offset.to_bits());
        if let Some((m, w)) = self.files.lock().unwrap().get(&key) {
            if *m == mtime {
                return Ok(w.clone());
            }
        }
        let w = Arc::new(crate::words::load(&key.0, offset).map_err(|e| anyhow!("words {}: {e}", key.0.display()))?);
        self.files.lock().unwrap().insert(key, (mtime, w.clone()));
        Ok(w)
    }
}

/// The words a captions layer reads, in scene time.
pub fn words_for(scene: &Scene, assets: &Assets, spec: &CaptionsSpec) -> Result<Arc<Vec<Word>>> {
    match &spec.words {
        CaptionWords::File(r) => assets.captions.file(assets.resolve(&r.path), r.offset),
        CaptionWords::Tag(WordsTag::Scene) => {
            if let Some(w) = &assets.captions.scene_live {
                return Ok(w.clone());
            }
            match &scene.words {
                Some(r) => assets.captions.file(assets.resolve(&r.path), r.offset),
                None => Ok(Arc::new(vec![])),
            }
        }
    }
}

/// The texture a captions layer shows at t, with the opacity factor and the
/// rise offset (layer px, down) to draw it with. None while no line shows.
pub fn layer_tex(scene: &Scene, assets: &mut Assets, layer: &Layer, spec: &CaptionsSpec, t: f32) -> Result<Option<(String, Arc<Tex>, f32, f32)>> {
    let words = words_for(scene, assets, spec)?;
    let ev = events(&words, spec);
    let Some(st) = state(&ev, spec, t) else { return Ok(None) };
    let mut look = spec.clone();
    look.words = CaptionWords::default();
    look.clears.clear();
    look.breaks.clear();
    if let Some(c) = speaker_at(&words, spec, t).and_then(|sp| spec.speakers.get(sp)) {
        look.color = *c;
    }
    look.speakers.clear();
    let style = serde_json::to_string(&(&look.font, look.size, look.color, look.fill, look.outline, look.outline_width, look.radius, look.pad, &layer.sticker, &layer.shadow, &layer.glow))?;
    let key = format!("cap|{style}|{:?}|{}|{}", st.text, st.prev, st.word_alpha);
    let tex = assets.cached_or_build(&key, |a| build(a, layer, &look, &st)).map_err(|e| anyhow!("layer \"{}\": {e:#}", layer.id))?;
    Ok(Some((key, tex, st.line, st.dy)))
}

/// PIL's textbbox((0, 0), s, anchor "la"): x from 0 (or the ink, if it starts
/// left of 0) to the advance (or the ink, if past it); y over the ink, from the ascender line.
pub fn ink_box(font: &ab_glyph::FontArc, size: f32, s: &str) -> [f32; 4] {
    use ab_glyph::{Font, ScaleFont};
    let asc = font.as_scaled(raster::px_scale(font, size)).ascent().ceil();
    let (mut x0, mut y0, mut x1, mut y1) = (0.0f32, f32::MAX, pil_width(font, size, s), f32::MIN);
    let scale = raster::px_scale(font, size);
    let sf = font.as_scaled(scale);
    let mut pen = 0.0;
    let mut prev = None;
    for ch in s.chars() {
        let id = sf.glyph_id(ch);
        if let Some(p) = prev {
            pen += sf.kern(p, id).round();
        }
        if let Some(og) = font.outline_glyph(id.with_scale_and_position(scale, ab_glyph::point(pen, asc))) {
            let b = og.px_bounds();
            x0 = x0.min(b.min.x);
            x1 = x1.max(b.max.x);
            y0 = y0.min(b.min.y);
            y1 = y1.max(b.max.y);
        }
        pen += sf.h_advance(id).round();
        prev = Some(id);
    }
    if y0 > y1 {
        (y0, y1) = (0.0, 0.0);
    }
    [x0.floor(), y0, x1.ceil(), y1]
}

/// PIL's textlength with FreeType's hinted, whole-px advances.
pub fn pil_width(font: &ab_glyph::FontArc, size: f32, s: &str) -> f32 {
    use ab_glyph::{Font, ScaleFont};
    let sf = font.as_scaled(raster::px_scale(font, size));
    let mut w = 0.0;
    let mut prev = None;
    for ch in s.chars() {
        let id = sf.glyph_id(ch);
        if let Some(p) = prev {
            w += sf.kern(p, id).round();
        }
        w += sf.h_advance(id).round();
        prev = Some(id);
    }
    w
}

fn build(assets: &Assets, layer: &Layer, spec: &CaptionsSpec, st: &CapState) -> Result<Tex> {
    use ab_glyph::{Font, ScaleFont};
    let font = assets.font(&spec.font)?;
    let size = spec.size;
    let [x0, y0, x1, y1] = ink_box(&font, size, &st.text);
    let (tw, th) = (x1 - x0, y1 - y0);
    let [pl, pt, pr, pb] = spec.pad.map(|v| v.round());
    let (w, h) = (tw + pl + pr, th + pt + pb);
    let mut pm = tiny_skia::Pixmap::new(w.max(1.0) as u32, h.max(1.0) as u32).ok_or_else(|| anyhow!("empty caption"))?;
    // fill inside the outline and the outline ring on its own: PIL replaces pixels, it doesn't blend
    let ow = spec.outline.map_or(0.0, |_| spec.outline_width.max(0.0));
    let paint = |c: Rgba| {
        let mut p = tiny_skia::Paint::default();
        p.set_color_rgba8(c[0], c[1], c[2], c[3]);
        p.anti_alias = true;
        p
    };
    let id = tiny_skia::Transform::identity();
    if let Some(inner) = raster::rounded_rect_path(ow, ow, w - 2.0 * ow, h - 2.0 * ow, (spec.radius - ow).max(0.0)) {
        pm.fill_path(&inner, &paint(spec.fill), tiny_skia::FillRule::Winding, id, None);
        if let (Some(oc), true) = (spec.outline, ow > 0.0) {
            let mut b = tiny_skia::PathBuilder::new();
            if let Some(outer) = raster::rounded_rect_path(0.0, 0.0, w, h, spec.radius) {
                b.push_path(&outer);
            }
            b.push_path(&inner);
            if let Some(ring) = b.finish() {
                pm.fill_path(&ring, &paint(oc), tiny_skia::FillRule::EvenOdd, id, None);
            }
        }
    }
    let mut img = raster::pixmap_to_image(&pm);
    let asc = font.as_scaled(raster::px_scale(&font, size)).ascent().ceil();
    let (tx, base) = (pl - x0, pt - y0 + asc);
    let prev: String = st.text.chars().take(st.prev).collect();
    let (old, new) = if st.prev > 0 { (prev.as_str(), st.text[prev.len()..].trim_start_matches(' ')) } else { ("", st.text.as_str()) };
    let c = spec.color;
    draw_replace(&mut img, &font, size, [c[0], c[1], c[2], c[3]], tx, base, old);
    let nx = if st.prev > 0 { tx + pil_width(&font, size, &format!("{prev} ")) } else { tx };
    let wa = (c[3] as f32 * st.word_alpha as f32 / 255.0).round() as u8;
    draw_replace(&mut img, &font, size, [c[0], c[1], c[2], wa], nx, base, new);
    // the layer's own rect is the box; the origin puts its edges on whole px
    // where draft_reel's int() put them, with the line's ink centered on the position
    let origin: Vec2 = [(w / 2.0).ceil() - w / 2.0, (th / 2.0 + pt).ceil() - h / 2.0];
    Ok(Assets::finish(layer, img, origin, [w, h]))
}

/// PIL ImageDraw.text on RGBA: each channel (alpha too) moves toward the ink by coverage.
fn draw_replace(img: &mut image::RgbaImage, font: &ab_glyph::FontArc, size: f32, ink: Rgba, x: f32, baseline: f32, s: &str) {
    let (w, h) = (img.width() as i32, img.height() as i32);
    crate::textfx::glyph_cover(font, size, x, baseline, s, true, |_, px, py, cov| {
        if px < 0 || py < 0 || px >= w || py >= h || cov <= 0.0 {
            return;
        }
        let p = img.get_pixel_mut(px as u32, py as u32);
        for i in 0..4 {
            p[i] = (p[i] as f32 + (ink[i] as f32 - p[i] as f32) * cov).round().clamp(0.0, 255.0) as u8;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    fn wt(v: &[(f32, &str)]) -> Vec<(f32, String)> {
        v.iter().map(|(t, w)| (*t, w.to_string())).collect()
    }
    #[test]
    fn groups_like_draft_reel() {
        let ev = groups(&wt(&[(0.0, "According"), (0.2, "to"), (0.4, "Google"), (0.6, "DeepMind’s"), (0.9, "report."), (1.2, "Then")]), 22);
        let texts: Vec<&str> = ev.iter().map(|e| e.1.as_str()).collect();
        assert_eq!(texts, ["According", "According to", "According to Google", "DeepMind’s", "DeepMind’s report.", "Then"]);
    }
    #[test]
    fn breaks_start_new_lines() {
        let words: Vec<Word> = [(1.0, "one"), (1.2, "story"), (1.4, "in"), (1.6, "which"), (2.0, "men"), (2.3, "are"), (2.6, "building")]
            .iter()
            .map(|(s, w)| Word { w: w.to_string(), s: *s, e: s + 0.15, ..Default::default() })
            .collect();
        let plain = events(&words, &CaptionsSpec::default());
        assert_eq!(plain[4].1, "one story in which men");
        // a break at 1.9996 (a rounded row start) puts "men" on a fresh line
        let spec = CaptionsSpec { breaks: vec![1.9996], ..Default::default() };
        let texts: Vec<String> = events(&words, &spec).into_iter().map(|e| e.1).collect();
        assert_eq!(texts, ["one", "one story", "one story in", "one story in which", "men", "men are", "men are building"]);
        // quotes pair within a row: a quote opened in one row and closed in the next stay as each row reads them
        let q: Vec<Word> = [(0.0, "\"Stop"), (1.0, "it\"")].iter().map(|(s, w)| Word { w: w.to_string(), s: *s, e: s + 0.1, ..Default::default() }).collect();
        let spec = CaptionsSpec { breaks: vec![1.0], ..Default::default() };
        let texts: Vec<String> = events(&q, &spec).into_iter().map(|e| e.1).collect();
        assert_eq!(texts, ["\u{201c}Stop", "it\u{201d}"]);
    }
    #[test]
    fn quotes() {
        assert_eq!(smart_quotes("\"don't\" 'hi'"), "\u{201c}don\u{2019}t\u{201d} \u{2018}hi\u{2019}");
    }
    #[test]
    fn state_fades() {
        let spec = CaptionsSpec { clears: vec![2.0], ..Default::default() };
        let ev = groups(&wt(&[(1.0, "Hello"), (1.5, "world.")]), 22);
        let mut ev = ev;
        ev.push((2.0, String::new()));
        assert!(state(&ev, &spec, 0.5).is_none());
        let s = state(&ev, &spec, 1.0).unwrap();
        assert_eq!((s.prev, s.word_alpha), (0, 255));
        assert!(s.line < 0.6 && s.dy > 0.0);
        let s = state(&ev, &spec, 1.53).unwrap();
        assert_eq!(s.prev, 5);
        assert!(s.word_alpha > 0 && s.word_alpha < 255);
        assert!(state(&ev, &spec, 2.5).is_none());
    }
    #[test]
    fn speakers_split_lines_and_colour_them() {
        let mk = |s: f32, w: &str, sp: &str| Word { w: w.into(), s, e: s + 0.1, speaker: Some(sp.into()) };
        let words = vec![mk(0.0, "why", "eve"), mk(0.2, "would", "eve"), mk(0.4, "it", "eve"), mk(1.0, "because", "vish")];
        let texts: Vec<String> = events(&words, &CaptionsSpec::default()).into_iter().map(|e| e.1).collect();
        assert_eq!(texts, ["why", "why would", "why would it", "because"]);
        let spec: CaptionsSpec = serde_json::from_str(r#"{"speakers": {"vish": [255, 214, 64, 255]}}"#).unwrap();
        assert_eq!(speaker_at(&words, &spec, 0.5), Some("eve"));
        assert_eq!(speaker_at(&words, &spec, 1.2), Some("vish"));
        assert_eq!(spec.speakers.get("vish"), Some(&[255, 214, 64, 255]));
    }
}
