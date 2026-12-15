//! Editor side of captions layers (inspector, timeline phrase segments, Add)
//! and the text extras (wrap, typewriter, caret, highlights, bubble tail).

use crate::panels::{color_row, field, label, num, path_row, row_f32, switch, LABEL_W};
use crate::timeline::T_SUBDUED;
use crate::App;
use cutout_core::anim::Track;
use cutout_core::captions::{self, CaptionWords, CaptionsSpec};
use cutout_core::scene::{TextSpec, WordsRef};
use cutout_core::textfx::{Caret, Mark, Tail, TailKind};
use eframe::egui::{self, pos2, Color32, Rect, RichText};
use egui_phosphor::regular as ph;

pub fn add_captions(app: &mut App) {
    crate::panels::add_layer(app, "captions", r#"{"type":"captions","words":"scene"}"#);
    let (w, h) = (app.scene.width as f32, app.scene.height as f32);
    if let Some(l) = app.scene.layers.last_mut() {
        // draft_reel's spot: centered, y 1580 of 1920
        l.transform.position = Track::constant([w / 2.0, (h * 1580.0 / 1920.0).round()]);
        l.t_in = 0.0;
        l.t_out = None;
    }
    app.edited();
}

/// Each caption line on the clip, from its first word until the next line or a clear.
pub fn paint_groups(app: &App, p: &egui::Painter, c: &CaptionsSpec, r: Rect, left: f32, compact: bool) {
    let Ok(words) = captions::words_for(&app.scene, &app.assets, c) else { return };
    let ev = captions::events(&words, c);
    let x_of = |t: f32| app.tl.x_of(left, t);
    let (y0, y1) = if compact { (r.min.y + 2.0, r.max.y - 2.0) } else { (r.min.y + 15.0, r.max.y - 2.0) };
    let font = egui::FontId::proportional(9.5);
    let mut i = 0;
    while i < ev.len() {
        if ev[i].1.is_empty() {
            i += 1;
            continue;
        }
        // a line runs while each event extends the one before it
        let mut j = i;
        while j + 1 < ev.len() && !ev[j + 1].1.is_empty() && ev[j + 1].1.starts_with(&ev[j].1) && ev[j + 1].1[ev[j].1.len()..].starts_with(' ') {
            j += 1;
        }
        let end = ev.get(j + 1).map_or(app.scene.duration, |e| e.0);
        let (xa, xb) = (x_of(ev[i].0 - c.lead), x_of(end - c.lead));
        let seg = Rect::from_min_max(pos2(xa.max(r.min.x) + 0.5, y0), pos2(xb.min(r.max.x) - 0.5, y1));
        if seg.width() > 1.0 {
            p.rect_filled(seg, 2.0, Color32::from_white_alpha(if i % 2 == 0 { 34 } else { 22 }));
            if seg.width() > 18.0 {
                p.with_clip_rect(seg.shrink2(egui::vec2(3.0, 0.0)).intersect(p.clip_rect())).text(
                    pos2(seg.min.x + 3.0, seg.center().y),
                    egui::Align2::LEFT_CENTER,
                    &ev[j].1,
                    font.clone(),
                    Color32::from_white_alpha(200),
                );
            }
        }
        i = j + 1;
    }
}

pub fn captions_inspector(ui: &mut egui::Ui, c: &mut CaptionsSpec, root: &std::path::Path, t: f32) -> bool {
    let mut ch = false;
    let mut file = matches!(c.words, CaptionWords::File(_));
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        label(ui, "Words");
        egui::ComboBox::from_id_salt("cap_words").selected_text(if file { "From a file" } else { "Scene words" }).show_ui(ui, |ui| {
            ch |= ui.selectable_value(&mut file, false, "Scene words").changed();
            ch |= ui.selectable_value(&mut file, true, "From a file").changed();
        });
    });
    match (&mut c.words, file) {
        (CaptionWords::File(_), false) => c.words = CaptionWords::default(),
        (CaptionWords::Tag(_), true) => c.words = CaptionWords::File(WordsRef { path: String::new(), offset: 0.0 }),
        _ => {}
    }
    if let CaptionWords::File(w) = &mut c.words {
        let cur = Some(w.path.clone()).filter(|p| !p.is_empty());
        let mut np = None;
        if path_row(ui, ph::SUBTITLES, "File", cur, root, &["json"], |p| np = Some(p)) {
            w.path = np.flatten().unwrap_or_default();
            ch = true;
        }
        ch |= num(ui, "Offset (s)", &mut w.offset, 0.01);
    }
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        label(ui, "Line chars");
        ch |= ui.add_sized([86.0, 20.0], egui::DragValue::new(&mut c.max_chars).range(1..=200)).on_hover_text("A line takes words while it stays this short").changed();
    });
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        label(ui, "Font");
        egui::ComboBox::from_id_salt("cap_font").selected_text(c.font.clone()).show_ui(ui, |ui| {
            ch |= ui.selectable_value(&mut c.font, "serif".to_string(), "serif (Instrument Serif)").changed();
            ch |= ui.selectable_value(&mut c.font, "mono".to_string(), "mono (Latin Modern Mono)").changed();
        });
    });
    ch |= num(ui, "Size", &mut c.size, 0.5);
    c.size = c.size.clamp(4.0, 600.0);
    ch |= color_row(ui, "Text", &mut c.color);
    ch |= color_row(ui, "Fill", &mut c.fill);
    let mut ol = c.outline.is_some();
    if switch(ui, &mut ol, "Outline") {
        c.outline = ol.then_some([255, 255, 255, 80]);
        ch = true;
    }
    if let Some(o) = &mut c.outline {
        ch |= color_row(ui, "Outline", o);
        ch |= num(ui, "Outline px", &mut c.outline_width, 0.1);
    }
    ch |= num(ui, "Radius", &mut c.radius, 0.5);
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        label(ui, "Pad");
        for (v, n) in c.pad.iter_mut().zip(["L ", "T ", "R ", "B "]) {
            ch |= ui.add_sized([38.0, 20.0], field(v, 0.5, n)).changed();
        }
    });
    ch |= num(ui, "Rise (px)", &mut c.rise_px, 0.5);
    ch |= num(ui, "Line fade (s)", &mut c.fade_line, 0.005);
    ch |= num(ui, "Word fade (s)", &mut c.fade_word, 0.005);
    ch |= num(ui, "Lead (s)", &mut c.lead, 0.005);
    c.fade_line = c.fade_line.max(0.0);
    c.fade_word = c.fade_word.max(0.0);
    let mut del = None;
    for (k, ct) in c.clears.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            label(ui, "Clear at");
            ch |= ui.add_sized([86.0, 20.0], egui::DragValue::new(ct).speed(0.01).max_decimals(2).suffix(" s")).changed();
            if ui.add(egui::Button::new(RichText::new(ph::X).size(11.0)).frame(false)).clicked() {
                del = Some(k);
            }
        });
    }
    if let Some(k) = del {
        c.clears.remove(k);
        ch = true;
    }
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        if ui.button(format!("{}  Clear here", ph::PLUS)).on_hover_text("The line goes away at the playhead (a pause in the voice)").clicked() {
            c.clears.push((t * 1000.0).round() / 1000.0);
            c.clears.sort_by(f32::total_cmp);
            ch = true;
        }
        if ui.button(format!("{}  New line here", ph::PLUS)).on_hover_text("The first word from the playhead on starts a new line (a row start)").clicked() {
            c.breaks.push((t * 1000.0).round() / 1000.0);
            c.breaks.sort_by(f32::total_cmp);
            ch = true;
        }
    });
    if !c.breaks.is_empty() {
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            ui.label(RichText::new(format!("{} forced line starts", c.breaks.len())).size(11.0).color(T_SUBDUED)).on_hover_text("captions.breaks in the scene JSON");
            if ui.add(egui::Button::new(RichText::new(ph::X).size(11.0)).frame(false)).on_hover_text("Remove them all").clicked() {
                c.breaks.clear();
                ch = true;
            }
        });
    }
    ch
}

/// Wrap, typewriter, caret, highlights and bubble tail for a text layer.
pub fn text_extras(ui: &mut egui::Ui, s: &mut TextSpec, t: f32, eps: f32) -> bool {
    let mut ch = false;
    let total = if s.lines.is_empty() { s.text.chars().count() } else { s.lines.iter().map(|l| l.text.chars().count() + 1).sum::<usize>().saturating_sub(1) };
    let mut wrap = s.wrap.is_some();
    if switch(ui, &mut wrap, "Wrap") {
        s.wrap = wrap.then_some(600.0);
        ch = true;
    }
    if let Some(w) = &mut s.wrap {
        ch |= num(ui, "Width (px)", w, 1.0);
        *w = w.max(10.0);
    }
    let mut tw = s.reveal.is_some();
    if switch(ui, &mut tw, "Typewriter") {
        // types the whole text over a second from the playhead
        s.reveal = tw.then(|| {
            let mut tr = Track::constant(0.0);
            tr.add_key(t, 0.0, eps, Default::default());
            tr.add_key(t + 1.0, total as f32, eps, Default::default());
            tr
        });
        ch = true;
    }
    if let Some(r) = &mut s.reveal {
        ch |= row_f32(ui, "Typed", r, t, eps, 0.1, 0.0..=1e6);
        ui.horizontal(|ui| {
            ui.add_space(24.0 + LABEL_W + 4.0);
            ui.label(RichText::new(format!("of {total} characters")).size(11.0).color(T_SUBDUED));
        });
    }
    let mut caret = s.caret.is_some();
    if switch(ui, &mut caret, "Caret") {
        s.caret = caret.then(Caret::default);
        ch = true;
    }
    if let Some(c) = &mut s.caret {
        ch |= num(ui, "Blink (Hz)", &mut c.blink_hz, 0.05);
        let mut own = c.color.is_some();
        if switch(ui, &mut own, "Own color") {
            c.color = own.then_some(s.color);
            ch = true;
        }
        if let Some(col) = &mut c.color {
            ch |= color_row(ui, "Caret", col);
        }
        ch |= switch(ui, &mut c.blink_typing, "Blink while typing");
        ch |= switch(ui, &mut c.hide_done, "Hide when typed");
    }
    let mut del = None;
    for (k, m) in s.marks.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            label(ui, "Highlight");
            if m.range.has_expr() || m.range.is_animated() {
                ui.label(RichText::new("range from an expression").size(11.0)).on_hover_text("Set in the scene file");
            } else {
                let v = &mut m.range.keys[0].v;
                let (mut a, mut b) = (v[0].max(0.0) as usize, v[1].max(0.0) as usize);
                ch |= ui.add_sized([44.0, 20.0], egui::DragValue::new(&mut a).range(0..=total)).on_hover_text("First character").changed();
                ch |= ui.add_sized([44.0, 20.0], egui::DragValue::new(&mut b).range(0..=total)).on_hover_text("End (exclusive)").changed();
                *v = [a as f32, b as f32];
            }
            ch |= ui.color_edit_button_srgba_unmultiplied(&mut m.color).changed();
            if ui.add(egui::Button::new(RichText::new(ph::X).size(11.0)).frame(false)).clicked() {
                del = Some(k);
            }
        });
        ch |= row_f32(ui, "Sweep", &mut m.progress, t, eps, 0.01, 0.0..=1.0);
    }
    if let Some(k) = del {
        s.marks.remove(k);
        ch = true;
    }
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        if ui.button(format!("{}  Highlight", ph::PLUS)).on_hover_text("A highlighter mark behind some characters").clicked() {
            s.marks.push(Mark::new(0, total));
            ch = true;
        }
    });
    let mut tail = s.tail.is_some();
    if switch(ui, &mut tail, "Bubble tail") {
        s.tail = tail.then(|| Tail { to: [120.0, 260.0], kind: TailKind::Wedge, width: None, root: None, progress: Track::constant(1.0), from: Default::default() });
        ch = true;
    }
    if let Some(tl) = &mut s.tail {
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            label(ui, "Kind");
            egui::ComboBox::from_id_salt("tail_kind").selected_text(if tl.kind == TailKind::Wedge { "Speech wedge" } else { "Thought dots" }).show_ui(ui, |ui| {
                ch |= ui.selectable_value(&mut tl.kind, TailKind::Wedge, "Speech wedge").changed();
                ch |= ui.selectable_value(&mut tl.kind, TailKind::Dots, "Thought dots").changed();
            });
        });
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            label(ui, "Points to");
            ch |= ui.add_sized([62.0, 20.0], field(&mut tl.to[0], 1.0, "X  ")).changed();
            ch |= ui.add_sized([62.0, 20.0], field(&mut tl.to[1], 1.0, "Y  ")).changed();
        });
        ui.horizontal(|ui| {
            ui.add_space(24.0 + LABEL_W + 4.0);
            ui.label(RichText::new("px from the box's").size(11.0).color(T_SUBDUED));
            egui::ComboBox::from_id_salt("tail_from").width(96.0).selected_text(tl.from.label()).show_ui(ui, |ui| {
                for c in cutout_core::textfx::Corner::ALL {
                    ch |= ui.selectable_value(&mut tl.from, c, c.label()).changed();
                }
            }).response.on_hover_text("The corner the tail is measured from: it stays there however long the text gets");
        });
        let mut w = tl.width.unwrap_or(if tl.kind == TailKind::Wedge { 88.0 } else { 60.0 });
        if num(ui, "Width", &mut w, 0.5) {
            tl.width = Some(w.max(1.0));
            ch = true;
        }
        ch |= row_f32(ui, "Tail", &mut tl.progress, t, eps, 0.01, 0.0..=1.0);
    }
    ch
}
