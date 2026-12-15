//! Inspector UI for effect stacks (layer and post), masks, track mattes,
//! parenting, the repeater and component instance params.

use crate::panels::{color_row, label, num, row_f32, row_f32_ex, row_vec2, row_vec2_ex, switch, LABEL_W};
use crate::timeline::{T_DEFAULT, T_SUBDUED};
use crate::{App, ACCENT};
use cutout_core::anim::{Track, Vec2};
use cutout_core::fx::{self, Effect, PDefault, PKind, Param, ParamDef};
use cutout_core::parts::{self, ParamKind};
use cutout_core::plan::{self, Affine};
use cutout_core::shape::{PathKind, ShapeSpec};
use cutout_core::Scene;
use eframe::egui::{self, Color32, RichText, Sense};
use egui_phosphor::regular as ph;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const ERR: Color32 = Color32::from_rgb(220, 90, 80);

/// "radius" -> "Radius", "c_one" -> "C one".
fn pretty(name: &str) -> String {
    let s = name.replace('_', " ");
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => s,
    }
}

fn small_btn(ui: &mut egui::Ui, icon: &str, tip: &str, enabled: bool) -> bool {
    ui.add_enabled(enabled, egui::Button::new(RichText::new(icon).size(11.0)).frame(false)).on_hover_text(tip).clicked()
}

/// A label column entry with a tooltip.
fn label_tip(ui: &mut egui::Ui, text: &str, tip: &str) {
    let r = ui.add_sized([LABEL_W, 20.0], egui::Label::new(RichText::new(text).color(T_SUBDUED).size(11.5)).truncate());
    if !tip.is_empty() {
        r.on_hover_text(tip);
    }
}

// ------------------------------------------------------------------ effects

/// An effect stack: each effect with on/off, reorder and remove, its
/// parameter rows when open, then "Add effect".
pub fn effects_ui(ui: &mut egui::Ui, fx: &mut Vec<Effect>, t: f32, eps: f32, salt: &str) -> bool {
    let mut ch = false;
    // (index, -1 up / +1 down / 0 remove)
    let mut action: Option<(usize, i32)> = None;
    let n = fx.len();
    for (k, e) in fx.iter_mut().enumerate() {
        ui.push_id((salt, k), |ui| {
            let def = e.def();
            let id = ui.make_persistent_id("fx_open");
            let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.add_space(6.0);
                let caret = if state.is_open() { ph::CARET_DOWN } else { ph::CARET_RIGHT };
                if ui.add(egui::Button::new(RichText::new(caret).size(11.0).color(T_SUBDUED)).frame(false)).clicked() {
                    state.toggle(ui);
                }
                let (eye, tip) = if e.enabled { (ph::EYE, "On: click to switch this effect off") } else { (ph::EYE_SLASH, "Off: click to switch it on") };
                if ui.add(egui::Button::new(RichText::new(eye).size(12.0).color(if e.enabled { ACCENT } else { T_SUBDUED })).frame(false)).on_hover_text(tip).clicked() {
                    e.enabled ^= true;
                    ch = true;
                }
                let name = def.map_or(e.kind.clone(), |d| d.label.to_string());
                let r = ui.add(egui::Label::new(RichText::new(name).size(12.0).color(if e.enabled { T_DEFAULT } else { T_SUBDUED })).truncate().sense(Sense::click()));
                let r = r.on_hover_text(def.map_or("Unknown effect type: kept as written", |d| d.help));
                if r.clicked() {
                    state.toggle(ui);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if small_btn(ui, ph::X, "Remove this effect", true) {
                        action = Some((k, 0));
                    }
                    if small_btn(ui, ph::ARROW_DOWN, "Move down (runs later)", k + 1 < n) {
                        action = Some((k, 1));
                    }
                    if small_btn(ui, ph::ARROW_UP, "Move up (runs earlier)", k > 0) {
                        action = Some((k, -1));
                    }
                });
            });
            state.store(ui.ctx());
            if state.is_open() {
                ch |= params_ui(ui, e, t, eps);
                ui.add_space(4.0);
            }
        });
    }
    match action {
        Some((k, 0)) => {
            fx.remove(k);
            ch = true;
        }
        Some((k, d)) => {
            let j = (k as i32 + d) as usize;
            if j < fx.len() {
                fx.swap(k, j);
                ch = true;
            }
        }
        None => {}
    }
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        egui::ComboBox::from_id_salt((salt, "add_fx")).width(170.0).height(420.0).selected_text(format!("{}  Add effect", ph::PLUS)).show_ui(ui, |ui| {
            for d in fx::EFFECTS {
                if ui.selectable_label(false, d.label).on_hover_text(d.help).clicked() {
                    fx.push(Effect::new(d.name));
                    ch = true;
                }
            }
        });
    });
    ch
}

/// One effect's parameter rows, from its definition (`mix` last). A
/// parameter that isn't stored shows its default and is stored on first edit.
fn params_ui(ui: &mut egui::Ui, e: &mut Effect, t: f32, eps: f32) -> bool {
    let mut ch = false;
    let Some(d) = e.def() else {
        for (k, v) in &e.params {
            raw_row(ui, k, &v.clone().to_raw_text());
        }
        return false;
    };
    for pd in d.all_params() {
        ui.push_id(pd.name, |ui| {
            let mut p = match e.get(pd.name) {
                Some(p) => p.clone(),
                None => Param::default_for(pd),
            };
            if let Param::Raw(v) = &p {
                let mut reset = false;
                ui.horizontal(|ui| {
                    raw_row(ui, pd.name, &v.to_string());
                    reset = small_btn(ui, ph::ARROW_COUNTER_CLOCKWISE, "Not in the expected form: reset to the default", true);
                });
                if reset {
                    if let Some(slot) = e.get_mut(pd.name) {
                        *slot = Param::default_for(pd);
                    }
                    ch = true;
                }
                return;
            }
            if param_row(ui, pd, &mut p, t, eps) {
                if let Some(slot) = e.get_mut(pd.name) {
                    *slot = p;
                }
                ch = true;
            }
        });
    }
    ch
}

trait RawText {
    fn to_raw_text(self) -> String;
}
impl RawText for Param {
    fn to_raw_text(self) -> String {
        match self {
            Param::Raw(v) => v.to_string(),
            p => format!("{p:?}"),
        }
    }
}

fn raw_row(ui: &mut egui::Ui, name: &str, text: &str) {
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        label(ui, &pretty(name));
        ui.add(egui::Label::new(RichText::new(text).monospace().size(10.5).weak()).truncate());
    });
}

fn param_row(ui: &mut egui::Ui, pd: &ParamDef, p: &mut Param, t: f32, eps: f32) -> bool {
    let name = pretty(pd.name);
    let mut ch = false;
    match (pd.kind, p) {
        (PKind::Num, Param::Num(tr)) => {
            let span = (pd.max - pd.min).abs().max(1e-3);
            let speed = (span / 300.0).clamp(1e-4, 10.0) as f64;
            let slider = (pd.max > pd.min).then_some(pd.min..=pd.max);
            ch |= row_f32_ex(ui, &name, pd.help, tr, t, eps, speed, -1e9..=1e9, slider);
        }
        (PKind::Vec2, Param::Vec2(tr)) => {
            let small = matches!(pd.default, PDefault::V(x, y) if x.abs() <= 1.0 && y.abs() <= 1.0) && !pd.px;
            ch |= row_vec2_ex(ui, &name, pd.help, tr, t, eps, if small { 0.005 } else { 1.0 });
        }
        (PKind::Color, Param::Color(c)) => {
            ch |= color_row(ui, &name, c);
        }
        (PKind::Choice(opts), Param::Choice(s)) => {
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                label_tip(ui, &name, pd.help);
                egui::ComboBox::from_id_salt("choice").width(120.0).selected_text(s.clone()).show_ui(ui, |ui| {
                    for o in opts {
                        if ui.selectable_label(s == o, *o).clicked() && s != o {
                            *s = o.to_string();
                            ch = true;
                        }
                    }
                });
            });
        }
        (PKind::Bool, Param::Bool(b)) => {
            ch |= switch(ui, b, &name);
        }
        (PKind::Text, Param::Text(s)) => {
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                label_tip(ui, &name, pd.help);
            });
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                ch |= ui.add(egui::TextEdit::multiline(s).code_editor().desired_rows(2).desired_width(f32::INFINITY)).changed();
            });
            if !s.trim().is_empty() {
                if let Err(e) = cutout_core::expr::Expr::parse(s) {
                    ui.horizontal(|ui| {
                        ui.add_space(24.0);
                        ui.label(RichText::new(e.marked(s)).color(ERR).monospace().size(10.5));
                    });
                }
            }
        }
        (PKind::Stops, Param::Stops(stops)) => {
            ch |= stops_ui(ui, &name, pd.help, stops);
        }
        (PKind::Points, Param::Points(pts)) => {
            ch |= points_ui(ui, &name, pd.help, pts);
        }
        (_, p) => raw_row(ui, pd.name, &p.clone().to_raw_text()),
    }
    ch
}

/// Gradient stops: position and color per row, like a gradient fill's.
fn stops_ui(ui: &mut egui::Ui, name: &str, help: &str, stops: &mut Vec<cutout_core::shape::Stop>) -> bool {
    let mut ch = false;
    let mut del = None;
    for (k, (pos, c)) in stops.iter_mut().enumerate() {
        ui.push_id(("stop", k), |ui| {
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                label_tip(ui, if k == 0 { name } else { "" }, help);
                ch |= ui.add_sized([54.0, 20.0], egui::DragValue::new(pos).speed(0.005).range(0.0..=1.0).max_decimals(3)).changed();
                ch |= ui.color_edit_button_srgba_unmultiplied(c).changed();
                if small_btn(ui, ph::X, "Remove this stop", true) {
                    del = Some(k);
                }
            });
        });
    }
    if let Some(k) = del.filter(|_| stops.len() > 1) {
        stops.remove(k);
        ch = true;
    }
    ui.horizontal(|ui| {
        ui.add_space(24.0 + LABEL_W);
        if ui.small_button(format!("{}  Stop", ph::PLUS)).clicked() {
            let last = stops.last().map_or([0, 0, 0, 255], |s| s.1);
            stops.push((1.0, last));
            ch = true;
        }
    });
    ch
}

/// Curve points: x and y (0..1) per row.
fn points_ui(ui: &mut egui::Ui, name: &str, help: &str, pts: &mut Vec<Vec2>) -> bool {
    let mut ch = false;
    let mut del = None;
    for (k, p) in pts.iter_mut().enumerate() {
        ui.push_id(("pt", k), |ui| {
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                label_tip(ui, if k == 0 { name } else { "" }, help);
                ch |= ui.add_sized([62.0, 20.0], egui::DragValue::new(&mut p[0]).speed(0.005).max_decimals(3).prefix("X  ")).changed();
                ch |= ui.add_sized([62.0, 20.0], egui::DragValue::new(&mut p[1]).speed(0.005).max_decimals(3).prefix("Y  ")).changed();
                if small_btn(ui, ph::X, "Remove this point", true) {
                    del = Some(k);
                }
            });
        });
    }
    if let Some(k) = del.filter(|_| pts.len() > 1) {
        pts.remove(k);
        ch = true;
    }
    ui.horizontal(|ui| {
        ui.add_space(24.0 + LABEL_W);
        if ui.small_button(format!("{}  Point", ph::PLUS)).clicked() {
            // halfway between the last two (or the middle)
            let n = pts.len();
            let np = if n >= 2 { [(pts[n - 2][0] + pts[n - 1][0]) / 2.0, (pts[n - 2][1] + pts[n - 1][1]) / 2.0] } else { [0.5, 0.5] };
            pts.push(np);
            pts.sort_by(|a, b| a[0].total_cmp(&b[0]));
            ch = true;
        }
    });
    ch
}

// ------------------------------------------------------------------ masks

/// The layer's box in its own px: from the texture the last frame drew, or
/// the kind's own size.
pub fn layer_box(app: &App, i: usize) -> Option<Vec2> {
    if let Some(p) = &app.last_plan {
        if let Some(it) = p.items.iter().find(|it| it.layer == i) {
            return Some(it.tex.size);
        }
    }
    match &app.scene.layers.get(i)?.kind {
        cutout_core::LayerKind::Solid(s) => Some(s.size),
        cutout_core::LayerKind::Shape(s) => Some(s.box_size()),
        cutout_core::LayerKind::Group(g) => Some(g.size),
        cutout_core::LayerKind::Shader(s) => Some(s.size),
        _ => None,
    }
}

fn new_mask(path: PathKind, size: Vec2) -> fx::Mask {
    fx::Mask {
        shape: ShapeSpec { path, size: Track::constant(size), fill: None, ..Default::default() },
        position: Track::constant([size[0] / 2.0, size[1] / 2.0]),
        anchor: Track::constant([0.5, 0.5]),
        ..fx::Mask::default()
    }
}

/// Masks: shape, mode, placement rows, invert; add a rectangle or an ellipse
/// the size of the layer, centered.
pub fn masks_ui(ui: &mut egui::Ui, masks: &mut fx::Masks, lsize: Option<Vec2>, t: f32, eps: f32) -> bool {
    let mut ch = false;
    let mut del = None;
    for (k, m) in masks.iter_mut().enumerate() {
        ui.push_id(("mask", k), |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.add_space(24.0);
                ui.label(RichText::new(format!("{}  Mask {}", ph::SELECTION, k + 1)).size(12.0).color(T_DEFAULT));
                let shown = match m.shape.path {
                    PathKind::Rect => "rectangle".to_string(),
                    PathKind::Ellipse => "ellipse".to_string(),
                    p => p.label().to_lowercase(),
                };
                egui::ComboBox::from_id_salt("mshape").width(80.0).selected_text(shown).show_ui(ui, |ui| {
                    for (p, n) in [(PathKind::Rect, "rectangle"), (PathKind::Ellipse, "ellipse")] {
                        if ui.selectable_label(m.shape.path == p, n).clicked() && m.shape.path != p {
                            if m.shape.path.uses_points() && m.shape.size.is_const(&[0.0, 0.0]) {
                                m.shape.size = Track::constant(m.shape.box_size());
                            }
                            m.shape.path = p;
                            ch = true;
                        }
                    }
                });
                egui::ComboBox::from_id_salt("mmode").width(72.0).selected_text(m.mode.label()).show_ui(ui, |ui| {
                    for md in fx::MaskMode::ALL {
                        ch |= ui.selectable_value(&mut m.mode, md, md.label()).changed();
                    }
                })
                .response
                .on_hover_text("How it combines with the masks above it (the first sets the coverage)");
                if small_btn(ui, ph::X, "Remove this mask", true) {
                    del = Some(k);
                }
            });
            if !m.shape.path.uses_points() {
                ch |= row_vec2(ui, "Size", &mut m.shape.size, t, eps, 1.0);
                if m.shape.path == PathKind::Rect {
                    ch |= num(ui, "Corner radius", &mut m.shape.radius, 0.5);
                }
            } else {
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    ui.label(RichText::new(format!("{} points (edit in the scene JSON)", m.shape.points.len())).weak().size(11.0));
                });
            }
            ch |= row_vec2_ex(ui, "Position", "Where the mask's anchor sits, layer px", &mut m.position, t, eps, 1.0);
            ch |= row_vec2_ex(ui, "Anchor", "The mask's own pivot as a fraction of its box", &mut m.anchor, t, eps, 0.005);
            ch |= row_f32(ui, "Scale", &mut m.scale, t, eps, 0.005, -20.0..=20.0);
            ch |= row_f32(ui, "Rotation", &mut m.rotation, t, eps, 0.25, -3600.0..=3600.0);
            ch |= row_f32_ex(ui, "Feather", "Soft edge: gaussian sigma in layer px", &mut m.feather, t, eps, 0.2, 0.0..=1000.0, Some(0.0..=100.0));
            ch |= row_f32(ui, "Opacity", &mut m.opacity, t, eps, 0.01, 0.0..=1.0);
            ch |= switch(ui, &mut m.invert, "Invert");
            ui.add_space(4.0);
        });
    }
    if let Some(k) = del {
        masks.remove(k);
        ch = true;
    }
    let size = lsize.unwrap_or([400.0, 400.0]).map(|v| v.round().max(1.0));
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        if ui.button(format!("{}  Rectangle", ph::PLUS)).on_hover_text("A rectangle mask the size of the layer").clicked() {
            masks.push(new_mask(PathKind::Rect, size));
            ch = true;
        }
        if ui.button(format!("{}  Ellipse", ph::PLUS)).on_hover_text("An ellipse mask the size of the layer").clicked() {
            masks.push(new_mask(PathKind::Ellipse, size));
            ch = true;
        }
    });
    ch
}

/// Track matte: another layer (None to switch off), its mode and whether
/// the matte layer still draws.
pub fn matte_ui(ui: &mut egui::Ui, matte: &mut Option<fx::Matte>, others: &[String]) -> bool {
    let mut ch = false;
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        label_tip(ui, "Track matte", "Show this layer only where another layer is");
        let cur = matte.as_ref().map_or("None".to_string(), |m| m.layer.clone());
        egui::ComboBox::from_id_salt("matte").width(150.0).selected_text(cur).show_ui(ui, |ui| {
            if ui.selectable_label(matte.is_none(), "None").clicked() && matte.is_some() {
                *matte = None;
                ch = true;
            }
            for id in others {
                let on = matte.as_ref().map_or(false, |m| &m.layer == id);
                if ui.selectable_label(on, id).clicked() && !on {
                    match matte {
                        Some(m) => m.layer = id.clone(),
                        None => *matte = Some(fx::Matte { layer: id.clone(), mode: fx::MatteMode::Alpha, show: false }),
                    }
                    ch = true;
                }
            }
        });
    });
    if let Some(m) = matte {
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            label(ui, "Matte mode");
            egui::ComboBox::from_id_salt("matte_mode").width(150.0).selected_text(m.mode.label()).show_ui(ui, |ui| {
                for md in fx::MatteMode::ALL {
                    ch |= ui.selectable_value(&mut m.mode, md, md.label()).changed();
                }
            });
        });
        if !others.contains(&m.layer) {
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                ui.label(RichText::new(format!("{}  no layer \"{}\"", ph::WARNING, m.layer)).color(ERR).size(11.0));
            });
        }
        ch |= switch(ui, &mut m.show, "Draw the matte layer too");
    }
    ch
}

// ------------------------------------------------------------------ parenting

/// Ids a layer can be parented to: every other layer that isn't one of its
/// descendants (that would make a loop).
pub fn parent_candidates(scene: &Scene, i: usize) -> Vec<String> {
    let me = &scene.layers[i].id;
    scene
        .layers
        .iter()
        .enumerate()
        .filter(|(j, l)| *j != i && !descends_from(scene, l, me))
        .map(|(_, l)| l.id.clone())
        .collect()
}

/// Does `l`'s parent chain reach `id`?
pub fn descends_from(scene: &Scene, l: &cutout_core::Layer, id: &str) -> bool {
    let mut cur = l.parent.as_deref();
    let mut n = 0;
    while let Some(p) = cur {
        if p == id {
            return true;
        }
        n += 1;
        if n > 64 {
            return false;
        }
        cur = scene.layer(p).and_then(|q| q.parent.as_deref());
    }
    false
}

/// The parent combo. Returns the new parent when it changes (applied by
/// `reparent`, which needs the whole scene).
pub fn parent_ui(ui: &mut egui::Ui, cur: Option<&str>, cands: &[String]) -> Option<Option<String>> {
    let mut out = None;
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        label_tip(ui, "Parent", "Ride on another layer's transform: position is then relative to its anchor point, turned and scaled with it, and opacity multiplies");
        egui::ComboBox::from_id_salt("parent").width(150.0).selected_text(cur.unwrap_or("None")).show_ui(ui, |ui| {
            if ui.selectable_label(cur.is_none(), "None").clicked() && cur.is_some() {
                out = Some(None);
            }
            for id in cands {
                let on = cur == Some(id.as_str());
                if ui.selectable_label(on, id).clicked() && !on {
                    out = Some(Some(id.clone()));
                }
            }
        });
    });
    out
}

/// Set a layer's parent, keeping it where it is on the canvas when its
/// position, turn and scale aren't animated.
pub fn reparent(scene: &mut Scene, i: usize, new: Option<String>, t: f32) {
    let l = &scene.layers[i];
    let (old, _) = plan::parent_frame(scene, l, t);
    let mut probe = l.clone();
    probe.parent = new.clone();
    let (nf, _) = plan::parent_frame(scene, &probe, t);
    let ang = |m: &Affine| m.d.atan2(m.a).to_degrees();
    let sc = |m: &Affine| m.det().abs().sqrt().max(1e-6);
    let still = |tr: &Track<f32>| !tr.is_animated() && !tr.has_expr();
    let tr = &l.transform;
    let pos = (!tr.position.is_animated() && !tr.position.has_expr()).then(|| tr.position.keys[0].v);
    let rot = still(&tr.rotation).then(|| tr.rotation.keys[0].v);
    let scale = still(&tr.scale).then(|| tr.scale.keys[0].v);
    let l = &mut scene.layers[i];
    if let (Some(p), Some(inv)) = (pos, nf.invert()) {
        let q = inv.apply(old.apply(p));
        l.transform.position.keys[0].v = [(q[0] * 100.0).round() / 100.0, (q[1] * 100.0).round() / 100.0];
    }
    if let Some(r) = rot {
        l.transform.rotation.keys[0].v = ((r + ang(&old) - ang(&nf)) * 100.0).round() / 100.0;
    }
    if let Some(s) = scale {
        l.transform.scale.keys[0].v = (s * sc(&old) / sc(&nf) * 1000.0).round() / 1000.0;
    }
    l.parent = new;
}

// ------------------------------------------------------------------ repeater

pub fn repeat_ui(ui: &mut egui::Ui, r: &mut Option<fx::Repeat>, t: f32, eps: f32) -> bool {
    let mut ch = false;
    let mut on = r.is_some();
    if switch(ui, &mut on, "Draw as copies") {
        *r = on.then(|| fx::Repeat {
            count: Track::constant(3.0),
            offset: fx::RepeatOffset { position: Track::constant([120.0, 0.0]), ..Default::default() },
            reverse: false,
        });
        ch = true;
    }
    let Some(r) = r else { return ch };
    const STEP: &str = "Per copy: position, rotation and time add, scale and opacity multiply. An expression gives copy i's whole offset (i, n).";
    ch |= row_f32_ex(ui, "Count", "How many copies (rounded down)", &mut r.count, t, eps, 0.05, 0.0..=10000.0, Some(1.0..=50.0));
    let o = &mut r.offset;
    ch |= row_vec2_ex(ui, "Step move", STEP, &mut o.position, t, eps, 1.0);
    ch |= row_f32_ex(ui, "Step turn", STEP, &mut o.rotation, t, eps, 0.25, -3600.0..=3600.0, None);
    ch |= row_f32_ex(ui, "Step scale", STEP, &mut o.scale, t, eps, 0.005, -20.0..=20.0, None);
    ch |= row_f32_ex(ui, "Step fade", STEP, &mut o.opacity, t, eps, 0.005, 0.0..=1.0, Some(0.0..=1.0));
    ch |= row_f32_ex(ui, "Step time", STEP, &mut o.time, t, eps, 0.01, -1e4..=1e4, None);
    ch |= switch(ui, &mut r.reverse, "Last copy at the back");
    ch
}

// ------------------------------------------------------------------ component params

type Decl = Arc<Vec<parts::Param>>;

thread_local! {
    /// Component declarations by path, with the file's mtime when read.
    static DECLS: std::cell::RefCell<HashMap<PathBuf, (Option<std::time::SystemTime>, Option<Decl>)>> = Default::default();
}

/// The `params` a scene file declares (None if it declares none), re-read
/// only when the file changes.
fn declaration(path: &Path) -> Option<Decl> {
    let mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    DECLS.with(|c| {
        let mut c = c.borrow_mut();
        if let Some((m, d)) = c.get(path) {
            if *m == mtime {
                return d.clone();
            }
        }
        let d = std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| v.get("params").cloned())
            .and_then(|p| serde_json::from_value::<Vec<parts::Param>>(p).ok())
            .filter(|p| !p.is_empty())
            .map(Arc::new);
        c.insert(path.to_path_buf(), (mtime, d.clone()));
        d
    })
}

fn color_of(v: &Value, t: f32) -> Option<([u8; 4], bool)> {
    if let Some(c) = v.as_str().and_then(parts::parse_color) {
        return Some((c, false));
    }
    if let Ok(tr) = serde_json::from_value::<Track<[u8; 4]>>(v.clone()) {
        return Some((tr.eval(t), tr.is_animated() || tr.has_expr()));
    }
    serde_json::from_value::<[u8; 3]>(v.clone()).ok().map(|c| ([c[0], c[1], c[2], 255], false))
}

fn bool_of(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().unwrap_or(0.0) != 0.0,
        Value::String(s) => matches!(s.as_str(), "true" | "yes" | "on" | "1"),
        _ => false,
    }
}

/// A comp layer's component params (when its scene declares any): one
/// control per param, showing the default until set; numbers keyframeable.
pub fn comp_params_ui(ui: &mut egui::Ui, c: &mut cutout_core::media::CompSpec, root: &Path, t: f32, eps: f32) -> bool {
    let path = if Path::new(&c.path).is_absolute() { PathBuf::from(&c.path) } else { root.join(&c.path) };
    let Some(decl) = declaration(&path) else { return false };
    let mut ch = false;
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        ui.label(RichText::new(format!("{}  Params", ph::PUZZLE_PIECE)).size(12.0).color(T_DEFAULT));
    });
    for p in decl.iter() {
        ui.push_id(("cparam", &p.key), |ui| {
            let set = c.params.contains_key(&p.key);
            let v = c.params.get(&p.key).unwrap_or(&p.default).clone();
            let name = p.label().to_string();
            let mut new: Option<Value> = None;
            let mut reset = false;
            ui.horizontal(|ui| {
                match p.kind {
                    ParamKind::Number => {
                        let mut tr = serde_json::from_value::<Track<f32>>(v.clone()).unwrap_or_else(|_| Track::constant(0.0));
                        let slider = match (p.min, p.max) {
                            (Some(a), Some(b)) if b > a => Some(a..=b),
                            _ => None,
                        };
                        let speed = slider.as_ref().map_or(0.05, |r| ((r.end() - r.start()) / 300.0).max(1e-4) as f64);
                        if row_f32_ex(ui, &name, &p.key, &mut tr, t, eps, speed, -1e9..=1e9, slider) {
                            new = serde_json::to_value(&tr).ok();
                        }
                    }
                    ParamKind::Color => {
                        let (mut col, keyed) = color_of(&v, t).unwrap_or(([255, 255, 255, 255], false));
                        if keyed {
                            ui.add_space(24.0);
                            label_tip(ui, &name, &p.key);
                            ui.label(RichText::new("keyed (edit in the scene JSON)").weak().size(11.0));
                        } else if color_row(ui, &name, &mut col) {
                            new = Some(serde_json::json!(col));
                        }
                    }
                    ParamKind::Text => {
                        ui.add_space(24.0);
                        label_tip(ui, &name, &p.key);
                        let mut s = v.as_str().map_or_else(|| if v.is_null() { String::new() } else { v.to_string() }, |s| s.to_string());
                        let te = if p.multiline { egui::TextEdit::multiline(&mut s).desired_rows(3) } else { egui::TextEdit::singleline(&mut s) };
                        if ui.add(te.desired_width(150.0)).changed() {
                            new = Some(Value::String(s));
                        }
                    }
                    ParamKind::List => {
                        ui.add_space(24.0);
                        label_tip(ui, &name, &p.key);
                        if let Some(x) = crate::insert::json_list_edit(ui, ("list_param", &p.key), &v, 150.0) {
                            new = Some(x);
                        }
                    }
                    ParamKind::Bool => {
                        let mut b = bool_of(&v);
                        if switch(ui, &mut b, &name) {
                            new = Some(Value::Bool(b));
                        }
                    }
                    ParamKind::Choice => {
                        ui.add_space(24.0);
                        label_tip(ui, &name, &p.key);
                        let cur = v.as_str().unwrap_or("").to_string();
                        let shown = p.choices.iter().find(|c| c.value() == cur).map_or(cur.clone(), |c| c.label().to_string());
                        egui::ComboBox::from_id_salt("choice").width(150.0).selected_text(shown).show_ui(ui, |ui| {
                            for opt in &p.choices {
                                if ui.selectable_label(opt.value() == cur, opt.label()).clicked() && opt.value() != cur {
                                    new = Some(Value::String(opt.value().to_string()));
                                }
                            }
                        });
                    }
                    ParamKind::Image => {
                        ui.add_space(24.0);
                        label_tip(ui, &name, &p.key);
                        let cur = v.as_str().unwrap_or("").to_string();
                        let dir = p.dir.clone().unwrap_or_else(|| cur.rsplit_once('/').map_or(String::new(), |d| d.0.to_string()));
                        let shown = if cur.is_empty() { "Choose…".to_string() } else { cur.rsplit('/').next().unwrap_or(&cur).to_string() };
                        let cb = egui::ComboBox::from_id_salt("image").width(130.0).height(360.0).selected_text(shown).show_ui(ui, |ui| {
                            // listed only while the menu is open
                            for f in image_files(root, &dir) {
                                let n = f.rsplit('/').next().unwrap_or(&f).to_string();
                                if ui.selectable_label(f == cur, n).clicked() && f != cur {
                                    new = Some(Value::String(f));
                                }
                            }
                        });
                        cb.response.on_hover_text(&cur);
                        if small_btn(ui, ph::FOLDER_OPEN, "Choose an image file…", true) {
                            if let Some(f) = rfd::FileDialog::new().add_filter("image", &["png", "jpg", "jpeg"]).set_directory(root.join(&dir)).pick_file() {
                                new = Some(Value::String(f.strip_prefix(root).unwrap_or(&f).to_string_lossy().to_string()));
                            }
                        }
                    }
                }
                if set && small_btn(ui, ph::ARROW_COUNTER_CLOCKWISE, "Back to the component's default", true) {
                    reset = true;
                }
            });
            if reset {
                c.params.remove(&p.key);
                ch = true;
            } else if let Some(v) = new {
                c.params.insert(p.key.clone(), v);
                ch = true;
            }
        });
    }
    ch
}

fn image_files(root: &Path, dir: &str) -> Vec<String> {
    use cutout_core::library::MediaKind;
    let mut f: Vec<String> = std::fs::read_dir(root.join(dir))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| MediaKind::of(p) == Some(MediaKind::Image))
        .map(|p| p.strip_prefix(root).unwrap_or(&p).to_string_lossy().to_string())
        .collect();
    f.sort();
    f
}
