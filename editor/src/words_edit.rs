//! Editing caption words: drag them on the Words row, fix one in the
//! inspector, or rewrite the whole transcript as text and let the timings
//! follow. Saved back to the scene's words file when the scene is saved.

use crate::timeline::{icon_button, T_SUBDUED};
use crate::App;
use cutout_core::words::Word;
use eframe::egui::{self, RichText};
use egui_phosphor::regular as ph;

const MIN_DUR: f32 = 0.04;

/// Neighbor limits for word i: it may not cross the words beside it.
pub fn bounds(words: &[Word], i: usize) -> (f32, f32) {
    let lo = if i > 0 { words[i - 1].e } else { f32::MIN };
    let hi = words.get(i + 1).map_or(f32::MAX, |w| w.s);
    (lo, hi)
}

pub fn touched(app: &mut App) {
    app.words_dirty = true;
    app.dirty = true;
}

/// Write the words file (offset added back, whisper's leading-space style).
pub fn save(app: &mut App) -> anyhow::Result<()> {
    let Some(r) = &app.scene.words else { return Ok(()) };
    let path = app.assets.resolve(&r.path);
    let round = |x: f32| (x as f64 * 1000.0).round() / 1000.0;
    let v: Vec<serde_json::Value> = app
        .words
        .iter()
        .map(|w| {
            let mut o = serde_json::json!({"w": format!(" {}", w.w), "s": round(w.s + r.offset), "e": round(w.e + r.offset)});
            if let Some(sp) = &w.speaker {
                o["speaker"] = serde_json::json!(sp);
            }
            o
        })
        .collect();
    std::fs::write(&path, serde_json::to_string(&v)?)?;
    app.words_dirty = false;
    Ok(())
}

/// Inspector for the selected word. Returns false when no word is selected.
pub fn inspector(app: &mut App, ui: &mut egui::Ui) -> bool {
    let Some(i) = app.tl.word.filter(|&i| i < app.words.len()) else {
        app.tl.word = None;
        return false;
    };
    ui.horizontal(|ui| {
        ui.label(RichText::new(ph::SUBTITLES).size(18.0).color(egui::Color32::from_rgb(200, 170, 120)));
        ui.label(RichText::new(format!("Word {} of {}", i + 1, app.words.len())).size(14.0).strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if icon_button(ui, ph::X, "Back to the scene", true) {
                app.tl.word = None;
            }
        });
    });
    ui.add_space(6.0);
    let (lo, hi) = bounds(&app.words, i);
    let mut ch = false;
    let te = ui.add(egui::TextEdit::singleline(&mut app.words[i].w).font(egui::FontId::proportional(16.0)).desired_width(f32::INFINITY));
    ch |= te.changed();
    let tab = te.has_focus() && ui.input(|inp| inp.key_pressed(egui::Key::Tab));
    let w = &mut app.words[i];
    egui::Grid::new("word_times").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
        ui.label(RichText::new("Start").color(T_SUBDUED));
        ch |= ui.add(egui::DragValue::new(&mut w.s).speed(0.005).range(lo..=w.e - MIN_DUR).suffix(" s").fixed_decimals(3)).changed();
        ui.end_row();
        ui.label(RichText::new("End").color(T_SUBDUED));
        ch |= ui.add(egui::DragValue::new(&mut w.e).speed(0.005).range(w.s + MIN_DUR..=hi).suffix(" s").fixed_decimals(3)).changed();
        ui.end_row();
    });
    ui.add_space(6.0);
    let mut go: Option<usize> = None;
    ui.horizontal(|ui| {
        if icon_button(ui, ph::CARET_LEFT, "Previous word", i > 0) {
            go = Some(i - 1);
        }
        if icon_button(ui, ph::CARET_RIGHT, "Next word (Tab in the text box)", i + 1 < app.words.len()) || tab {
            go = Some((i + 1).min(app.words.len() - 1));
        }
        ui.separator();
        let t = app.t;
        let w = &app.words[i];
        if icon_button(ui, ph::SCISSORS, "Split this word at the playhead into two", t > w.s + MIN_DUR && t < w.e - MIN_DUR) {
            let mut b = w.clone();
            app.words[i].e = t;
            b.s = t;
            b.w = "…".into();
            app.words.insert(i + 1, b);
            go = Some(i + 1);
            ch = true;
        }
        if icon_button(ui, ph::ARROWS_IN_LINE_HORIZONTAL, "Merge with the next word", i + 1 < app.words.len()) {
            let n = app.words.remove(i + 1);
            app.words[i].w = format!("{} {}", app.words[i].w, n.w);
            app.words[i].e = n.e;
            ch = true;
        }
        if icon_button(ui, ph::PLUS, "Add a word after this one", true) {
            let (_, hi) = bounds(&app.words, i);
            let s = app.words[i].e;
            let e = if hi < f32::MAX { hi.max(s + MIN_DUR) } else { s + 0.3 };
            if e - s >= MIN_DUR {
                app.words.insert(i + 1, Word { w: "new".into(), s, e, speaker: app.words[i].speaker.clone() });
            } else {
                // no gap: take the second half of this word
                let mid = (app.words[i].s + app.words[i].e) / 2.0;
                app.words[i].e = mid;
                app.words.insert(i + 1, Word { w: "new".into(), s: mid, e: s, speaker: app.words[i].speaker.clone() });
            }
            go = Some(i + 1);
            ch = true;
        }
        if icon_button(ui, ph::TRASH, "Delete this word", true) {
            app.words.remove(i);
            go = if app.words.is_empty() { None } else { Some(i.min(app.words.len() - 1)) };
            app.tl.word = go;
            ch = true;
        }
    });
    if let Some(j) = go {
        app.tl.word = Some(j);
        app.t = app.words[j].s;
        app.playing = None;
    }
    ui.add_space(8.0);
    if ui.button(format!("{}  Edit the whole transcript…", ph::TEXT_ALIGN_LEFT)).clicked() {
        open_transcript(app);
    }
    if ch {
        touched(app);
    }
    true
}

pub fn open_transcript(app: &mut App) {
    // a line break wherever the speaker pauses, so it reads like sentences
    let mut s = String::new();
    for (k, w) in app.words.iter().enumerate() {
        if k > 0 {
            s.push(if w.s - app.words[k - 1].e > 0.45 { '\n' } else { ' ' });
        }
        s.push_str(&w.w);
    }
    app.transcript = Some(s);
}

pub fn transcript_window(app: &mut App, ctx: &egui::Context) {
    let Some(mut text) = app.transcript.take() else { return };
    let mut open = true;
    let mut apply = false;
    egui::Window::new(format!("{}  Transcript", ph::SUBTITLES))
        .open(&mut open)
        .default_size([520.0, 420.0])
        .resizable(true)
        .show(ctx, |ui| {
            ui.label(
                RichText::new("Fix words as plain text. Words you keep keep their timing; changed or added words share the time of the words they replace.")
                    .color(T_SUBDUED)
                    .size(11.5),
            );
            ui.add_space(4.0);
            egui::ScrollArea::vertical().max_height(ui.available_height() - 36.0).show(ui, |ui| {
                ui.add(egui::TextEdit::multiline(&mut text).desired_width(f32::INFINITY).desired_rows(14).font(egui::FontId::proportional(14.0)));
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                apply = ui.button(format!("{}  Apply", ph::CHECK)).clicked();
                let n = text.split_whitespace().count();
                ui.label(RichText::new(format!("{n} words (was {})", app.words.len())).color(T_SUBDUED));
            });
        });
    if apply {
        app.words = retext(&app.words, &text);
        app.tl.word = None;
        touched(app);
        app.status = format!("transcript applied: {} words (save to write the words file)", app.words.len());
    } else if open {
        app.transcript = Some(text);
    }
}

/// New word list for edited text: words that match the old ones (in order)
/// keep their times; each changed run takes the span of the run it replaces,
/// split by length; pure insertions squeeze in beside their neighbor.
pub fn retext(old: &[Word], text: &str) -> Vec<Word> {
    let new: Vec<&str> = text.split_whitespace().collect();
    let (n, m) = (old.len(), new.len());
    // LCS table on exact words
    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for a in (0..n).rev() {
        for b in (0..m).rev() {
            dp[a][b] = if old[a].w == new[b] { dp[a + 1][b + 1] + 1 } else { dp[a + 1][b].max(dp[a][b + 1]) };
        }
    }
    let mut pairs = vec![];
    let (mut a, mut b) = (0, 0);
    while a < n && b < m {
        if old[a].w == new[b] {
            pairs.push((a, b));
            a += 1;
            b += 1;
        } else if dp[a + 1][b] >= dp[a][b + 1] {
            a += 1;
        } else {
            b += 1;
        }
    }
    pairs.push((n, m));
    let mut out: Vec<Word> = vec![];
    let (mut a0, mut b0) = (0, 0);
    for (a1, b1) in pairs {
        let run: Vec<&str> = new[b0..b1].to_vec();
        if !run.is_empty() {
            let (s, e) = if a1 > a0 {
                (old[a0].s, old[a1 - 1].e)
            } else {
                // inserted with nothing replaced: the gap between neighbors, or share the previous word
                let prev_e = out.last().map(|w| w.e).unwrap_or_else(|| old.first().map_or(0.0, |w| w.s - 0.3 * run.len() as f32));
                let next_s = old.get(a1).map_or(prev_e + 0.3 * run.len() as f32, |w| w.s);
                if next_s - prev_e >= MIN_DUR * run.len() as f32 {
                    (prev_e, next_s)
                } else if let Some(p) = out.pop() {
                    let mut r = vec![p.w.as_str().to_string()];
                    r.extend(run.iter().map(|s| s.to_string()));
                    spread(&mut out, &r.iter().map(|s| s.as_str()).collect::<Vec<_>>(), p.s, p.e.max(next_s));
                    a0 = a1;
                    b0 = b1;
                    if a1 < n {
                        out.push(old[a1].clone());
                        a0 = a1 + 1;
                        b0 = b1 + 1;
                    }
                    continue;
                } else {
                    (prev_e, next_s.max(prev_e + MIN_DUR * run.len() as f32))
                }
            };
            spread(&mut out, &run, s, e);
        }
        if a1 < n {
            out.push(old[a1].clone());
        }
        a0 = a1 + 1;
        b0 = b1 + 1;
    }
    out
}

fn spread(out: &mut Vec<Word>, run: &[&str], s: f32, e: f32) {
    let weight: f32 = run.iter().map(|w| w.chars().count() as f32 + 1.0).sum();
    let mut t = s;
    for w in run {
        let d = (e - s) * (w.chars().count() as f32 + 1.0) / weight;
        out.push(Word { w: w.to_string(), s: t, e: t + d, ..Default::default() });
        t += d;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn w(x: &str, s: f32, e: f32) -> Word {
        Word { w: x.into(), s, e, ..Default::default() }
    }
    #[test]
    fn keeps_and_replaces() {
        let old = vec![w("It's", 0.0, 0.2), w("been", 0.2, 0.4), w("hypothesised", 0.4, 1.0), w("that", 1.0, 1.2)];
        let r = retext(&old, "It's been hypothesized that");
        assert_eq!(r.len(), 4);
        assert_eq!(r[2].w, "hypothesized");
        assert_eq!((r[2].s, r[2].e), (0.4, 1.0));
        assert_eq!((r[3].s, r[3].e), (1.0, 1.2));
        let r = retext(&old, "It's long been hypothesized that");
        assert_eq!(r.len(), 5);
        assert!(r.windows(2).all(|p| p[0].e <= p[1].s + 1e-5));
        let r = retext(&old, "It's that");
        assert_eq!(r.iter().map(|w| w.w.as_str()).collect::<Vec<_>>(), ["It's", "that"]);
    }
}
