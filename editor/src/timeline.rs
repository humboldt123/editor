//! The timeline: a row per layer (and the camera) with its in/out bar and
//! keyframes, expandable into one row per property. Keys drag with snapping
//! to frames, the playhead, other keys, caption words and beats.

use crate::keys::{self, KeyRef, PropId, CAMERA};
use crate::{App, ACCENT};
use cutout_core::anim::Ease;
use cutout_core::{Layer, LayerKind};
use eframe::egui::{self, pos2, vec2, Color32, Pos2, Rect, Sense, Stroke};
use std::collections::HashSet;

const LABEL_W: f32 = 230.0;
const RULER_H: f32 = 24.0;
const ROW_H: f32 = 24.0;
const PROP_H: f32 = 21.0;
const SNAP_PX: f32 = 7.0;

#[derive(Default)]
pub struct TlState {
    pub pps: f32,
    pub scroll_t: f32,
    pub scroll_y: f32,
    pub expanded: HashSet<String>,
    pub camera_expanded: bool,
    pub sel: Vec<KeyRef>,
    drag: Option<TlDrag>,
    clip: Vec<(usize, PropId, f32, serde_json::Value)>,
    pub curve: Option<KeyRef>,
    pub show_curve: bool,
    ctx_hit: Option<Hit>,
    snap_line: Option<f32>,
    pub scrubbing: bool,
}

enum TlDrag {
    Scrub,
    Keys { start_x: f32, anchor: f32, orig: Vec<f32>, moved: bool },
    Layer { layer: usize, start_x: f32, orig: Box<Layer>, edge: Edge },
    Marquee { start: Pos2, add: bool },
    Reorder { from: usize, start_y: f32, moved: bool },
}

#[derive(Clone, Copy, PartialEq)]
enum Edge {
    Body,
    In,
    Out,
}

#[derive(Clone, Copy, PartialEq)]
enum RowKind {
    Camera,
    Layer(usize),
    Prop(usize, PropId),
}

#[derive(Clone)]
enum Hit {
    Ruler,
    Keys(Vec<KeyRef>),
    Bar(usize, Edge),
    Toggle(RowKind),
    Eye(usize),
    Lock(usize),
    KeyButton(usize, PropId),
    Label(RowKind),
    Empty,
}

struct Row {
    kind: RowKind,
    y: f32,
    h: f32,
}

fn type_color(l: &Layer) -> Color32 {
    match l.kind {
        LayerKind::Image(_) => Color32::from_rgb(62, 112, 132),
        LayerKind::Text(_) => Color32::from_rgb(150, 108, 64),
        LayerKind::Solid(_) => Color32::from_rgb(96, 96, 102),
        LayerKind::Baked(_) => Color32::from_rgb(116, 86, 148),
    }
}
const CAMERA_COL: Color32 = Color32::from_rgb(84, 112, 74);

impl TlState {
    fn x_of(&self, left: f32, t: f32) -> f32 {
        left + (t - self.scroll_t) * self.pps
    }
    fn t_of(&self, left: f32, x: f32) -> f32 {
        self.scroll_t + (x - left) / self.pps
    }
}

/// Every time a key or edge may snap to, except the keys being dragged.
fn snap_targets(app: &App, exclude: &[KeyRef]) -> Vec<f32> {
    let mut v = vec![0.0, app.scene.duration, app.t];
    for (k, t) in keys::all_keys(&app.scene) {
        if !exclude.contains(&k) {
            v.push(t);
        }
    }
    for l in &app.scene.layers {
        v.push(l.t_in);
        if let Some(o) = l.t_out {
            v.push(o);
        }
    }
    for w in &app.words {
        v.push(w.s);
        v.push(w.e);
    }
    v.extend(app.beats.iter().copied());
    v
}

/// Snap t to a target within SNAP_PX, else to the frame grid. Returns (t, snapped target).
fn snap(app: &App, t: f32, exclude: &[KeyRef], pps: f32, enabled: bool) -> (f32, Option<f32>) {
    if enabled {
        let th = SNAP_PX / pps;
        let mut best: Option<f32> = None;
        for c in snap_targets(app, exclude) {
            if (c - t).abs() < th && best.map_or(true, |b| (c - t).abs() < (b - t).abs()) {
                best = Some(c);
            }
        }
        if let Some(b) = best {
            return (b.clamp(0.0, app.scene.duration), Some(b));
        }
    }
    (app.quantize(t), None)
}

fn rows(app: &App, top: f32) -> Vec<Row> {
    let tl = &app.tl;
    let mut v = vec![];
    let mut y = top - tl.scroll_y;
    v.push(Row { kind: RowKind::Camera, y, h: ROW_H });
    y += ROW_H;
    if tl.camera_expanded {
        for p in keys::camera_props(&app.scene) {
            v.push(Row { kind: RowKind::Prop(CAMERA, p), y, h: PROP_H });
            y += PROP_H;
        }
    }
    for i in (0..app.scene.layers.len()).rev() {
        let l = &app.scene.layers[i];
        v.push(Row { kind: RowKind::Layer(i), y, h: ROW_H });
        y += ROW_H;
        if tl.expanded.contains(&l.id) {
            for p in keys::props_of(l) {
                v.push(Row { kind: RowKind::Prop(i, p), y, h: PROP_H });
                y += PROP_H;
            }
        }
    }
    v
}

/// Keys drawn on a row: (time, the keys at that time, ease of the first).
fn row_keys(app: &App, kind: RowKind) -> Vec<(f32, Vec<KeyRef>, Ease)> {
    let mut out: Vec<(f32, Vec<KeyRef>, Ease)> = vec![];
    let props: Vec<(usize, PropId)> = match kind {
        RowKind::Camera => keys::camera_props(&app.scene).into_iter().map(|p| (CAMERA, p)).collect(),
        RowKind::Layer(i) => keys::props_of(&app.scene.layers[i]).into_iter().map(|p| (i, p)).collect(),
        RowKind::Prop(i, p) => vec![(i, p)],
    };
    for (layer, p) in props {
        let Some(tr) = keys::track(&app.scene, layer, p) else { continue };
        if tr.len() < 2 {
            continue;
        }
        for i in 0..tr.len() {
            let t = tr.time(i);
            let kr = KeyRef { layer, prop: p, idx: i };
            if let Some(e) = out.iter_mut().find(|e| (e.0 - t).abs() < 1e-4) {
                e.1.push(kr);
            } else {
                out.push((t, vec![kr], tr.ease(i)));
            }
        }
    }
    out
}

fn diamond(p: &egui::Painter, c: Pos2, r: f32, ease: Ease, fill: Color32, stroke: Stroke) {
    match ease {
        Ease::Hold => {
            p.rect(Rect::from_center_size(c, vec2(r * 1.6, r * 1.6)), 0.0, fill, stroke, egui::StrokeKind::Middle);
        }
        Ease::Linear => {
            p.circle(c, r * 0.85, fill, stroke);
        }
        _ => {
            p.add(egui::Shape::convex_polygon(vec![c + vec2(0.0, -r), c + vec2(r, 0.0), c + vec2(0.0, r), c + vec2(-r, 0.0)], fill, stroke));
        }
    }
}

pub fn timeline(app: &mut App, ctx: &egui::Context) {
    egui::TopBottomPanel::bottom("timeline").resizable(true).default_height(300.0).min_height(150.0).show(ctx, |ui| {
        toolbar(app, ui);
        let area = ui.available_rect_before_wrap();
        let resp = ui.allocate_rect(area, Sense::click_and_drag());
        body(app, ui, area, &resp);
    });
    curve_window(app, ctx);
}

fn toolbar(app: &mut App, ui: &mut egui::Ui) {
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.menu_button("＋ Layer", |ui| {
            if ui.button("🖼  Image…").clicked() {
                ui.close_menu();
                crate::panels::add_image(app);
            }
            if ui.button("🎞  Video…").clicked() {
                ui.close_menu();
                crate::panels::add_video(app);
            }
            if ui.button("T  Text").clicked() {
                ui.close_menu();
                crate::panels::add_layer(app, "text", r#"{"type":"text","text":"New text","font":"serif","size":72,"color":[250,247,238,255],"box":{"fill":[14,14,14,255],"pad":[28,12]}}"#);
            }
            if ui.button("■  Solid").clicked() {
                ui.close_menu();
                crate::panels::add_layer(app, "solid", r#"{"type":"solid","color":[214,52,40,255],"size":[400,400]}"#);
            }
        });
        let has = app.selected.is_some();
        let mut act = None;
        if ui.add_enabled(has, egui::Button::new("Duplicate")).on_hover_text("Duplicate the selected layer (⌘D)").clicked() {
            act = Some("dup");
        }
        if ui.add_enabled(has, egui::Button::new("Delete")).on_hover_text("Delete the selected layer").clicked() {
            act = Some("del");
        }
        if let (Some(a), Some(i)) = (act, app.selected) {
            crate::panels::layer_action(app, i, a);
        }
        ui.separator();
        let has_sel = !app.tl.sel.is_empty();
        ui.label(egui::RichText::new("Ease").weak());
        for e in Ease::NAMED {
            if ui.add_enabled(has_sel, egui::Button::new(e.label()).small()).on_hover_text("Set the ease leaving the selected keys").clicked() {
                set_ease_selected(app, e);
            }
        }
        ui.toggle_value(&mut app.tl.show_curve, "Curve…").on_hover_text("Edit the selected key's ease as a bezier curve");
        ui.separator();
        if ui.button("Key all").on_hover_text("Key position, scale, rotation and opacity of the selected layer at the playhead (K)").clicked() {
            key_all(app);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("Fit").clicked() {
                app.tl.pps = 0.0;
            }
            ui.label(egui::RichText::new(format!("{} keys selected", app.tl.sel.len())).weak().small());
        });
    });
}

fn set_ease_selected(app: &mut App, e: Ease) {
    let sel = app.tl.sel.clone();
    for k in sel {
        if let Some(tr) = keys::track_mut(&mut app.scene, k.layer, k.prop) {
            if k.idx < tr.len() {
                tr.set_ease(k.idx, e);
            }
        }
    }
    app.edited();
}

pub fn key_all(app: &mut App) {
    let Some(i) = app.selected else { return };
    let t = app.quantize(app.t);
    let eps = app.frame_dt() * 0.5;
    let tr = &mut app.scene.layers[i].transform;
    macro_rules! k {
        ($f:expr) => {{
            let v = $f.eval(t);
            if !$f.is_animated() && $f.keys[0].t == 0.0 && t > eps {
                $f.keys[0].ease = Ease::Smooth;
            }
            $f.add_key(t, v, eps, Ease::Smooth);
        }};
    }
    k!(tr.position);
    k!(tr.scale);
    k!(tr.rotation);
    k!(tr.opacity);
    let id = app.scene.layers[i].id.clone();
    app.tl.expanded.insert(id);
    app.edited();
}

fn delete_selected(app: &mut App) {
    let mut sel = app.tl.sel.clone();
    // highest index first so indices stay valid
    sel.sort_by(|a, b| b.idx.cmp(&a.idx));
    for k in sel {
        if let Some(tr) = keys::track_mut(&mut app.scene, k.layer, k.prop) {
            if k.idx < tr.len() {
                tr.remove(k.idx);
            }
        }
    }
    app.tl.sel.clear();
    app.tl.curve = None;
    app.edited();
}

fn copy_selected(app: &mut App) {
    let Some(t0) = app.tl.sel.iter().filter_map(|k| keys::track(&app.scene, k.layer, k.prop).map(|tr| tr.time(k.idx))).reduce(f32::min) else { return };
    app.tl.clip = app
        .tl
        .sel
        .iter()
        .filter_map(|k| keys::track(&app.scene, k.layer, k.prop).map(|tr| (k.layer, k.prop, tr.time(k.idx) - t0, tr.key_json(k.idx))))
        .collect();
    app.status = format!("copied {} keys", app.tl.clip.len());
}

/// Paste at the playhead: into the selected layer when there is one, else back where they came from.
fn paste(app: &mut App) {
    let eps = app.frame_dt() * 0.5;
    let target = app.selected;
    let mut new_sel = vec![];
    for (layer, prop, dt, json) in app.tl.clip.clone() {
        let layer = if layer == CAMERA { CAMERA } else { target.unwrap_or(layer) };
        let t = app.quantize(app.t + dt);
        if let Some(tr) = keys::track_mut(&mut app.scene, layer, prop) {
            if let Some(idx) = tr.insert_json(t, &json, eps) {
                new_sel.push(KeyRef { layer, prop, idx });
            }
        }
    }
    if !new_sel.is_empty() {
        app.tl.sel = new_sel;
        app.edited();
    }
}

fn shift_layer(l: &mut Layer, d: f32) {
    let tr = &mut l.transform;
    for k in &mut tr.position.keys {
        k.t += d;
    }
    for k in &mut tr.anchor.keys {
        k.t += d;
    }
    for t in [&mut tr.scale, &mut tr.rotation, &mut tr.opacity, &mut tr.z] {
        if t.is_animated() {
            for k in &mut t.keys {
                k.t += d;
            }
        }
    }
    if !l.transform.position.is_animated() {
        l.transform.position.keys[0].t = 0.0;
    }
    if !l.transform.anchor.is_animated() {
        l.transform.anchor.keys[0].t = 0.0;
    }
    if let LayerKind::Text(tx) = &mut l.kind {
        if let Some(v) = &mut tx.value {
            if v.is_animated() {
                for k in &mut v.keys {
                    k.t += d;
                }
            }
        }
    }
    for s in &mut l.shake {
        s.t += d;
    }
}

fn body(app: &mut App, ui: &mut egui::Ui, area: Rect, resp: &egui::Response) {
    let p = ui.painter_at(area);
    let left = area.min.x + LABEL_W;
    let track_w = (area.max.x - left).max(50.0);
    if app.tl.pps <= 0.0 {
        app.tl.pps = track_w / (app.scene.duration * 1.04).max(0.5);
        app.tl.scroll_t = -12.0 / app.tl.pps;
    }
    let extra_h = crate::audio::extra_rows_height(app);
    let rows_top = area.min.y + RULER_H + extra_h;
    let rows = rows(app, rows_top);
    let content_h = rows.last().map_or(0.0, |r| r.y + r.h + app.tl.scroll_y - rows_top);

    // ---------------- scroll / zoom
    if resp.hovered() {
        let (scroll, zoom, mods, hover) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.modifiers, i.pointer.hover_pos()));
        let mx = hover.map_or(left, |h| h.x.max(left));
        if zoom != 1.0 || (mods.command && scroll.y != 0.0) {
            let f = if zoom != 1.0 { zoom } else { (scroll.y * 0.01).exp() };
            let tm = app.tl.t_of(left, mx);
            app.tl.pps = (app.tl.pps * f).clamp(8.0, 4000.0);
            app.tl.scroll_t = tm - (mx - left) / app.tl.pps;
        } else {
            let (dx, dy) = if mods.shift { (scroll.y, 0.0) } else { (scroll.x, scroll.y) };
            app.tl.scroll_t -= dx / app.tl.pps;
            app.tl.scroll_y = (app.tl.scroll_y - dy).clamp(0.0, (content_h - (area.max.y - rows_top) + 20.0).max(0.0));
        }
    }

    // keep 0s near the left edge and the end on screen
    let span = track_w / app.tl.pps;
    let lo = -12.0 / app.tl.pps;
    let hi = (app.scene.duration - span * 0.5).max(lo);
    app.tl.scroll_t = app.tl.scroll_t.clamp(lo, hi);

    // ---------------- hit testing
    let hit_at = |app: &App, pos: Pos2| -> Hit {
        if pos.y < area.min.y + RULER_H {
            return if pos.x >= left { Hit::Ruler } else { Hit::Empty };
        }
        if pos.y < rows_top {
            return if pos.x >= left { Hit::Ruler } else { Hit::Empty };
        }
        let Some(row) = rows.iter().find(|r| pos.y >= r.y && pos.y < r.y + r.h) else { return Hit::Empty };
        let cy = row.y + row.h / 2.0;
        if pos.x < left {
            let x = pos.x - area.min.x;
            return match row.kind {
                RowKind::Camera | RowKind::Layer(_) if x < 21.0 => Hit::Toggle(row.kind),
                RowKind::Layer(i) if x < 39.0 => Hit::Eye(i),
                RowKind::Layer(i) if x < 57.0 => Hit::Lock(i),
                RowKind::Prop(i, p) if (30.0..50.0).contains(&x) => Hit::KeyButton(i, p),
                k => Hit::Label(k),
            };
        }
        // keys first
        let mut best: Option<(f32, Vec<KeyRef>)> = None;
        for (t, ks, _) in row_keys(app, row.kind) {
            let d = (app.tl.x_of(left, t) - pos.x).abs();
            if d < 7.0 && (pos.y - cy).abs() < 9.0 && best.as_ref().map_or(true, |b| d < b.0) {
                best = Some((d, ks));
            }
        }
        if let Some((_, ks)) = best {
            return Hit::Keys(ks);
        }
        if let RowKind::Layer(i) = row.kind {
            let l = &app.scene.layers[i];
            let x0 = app.tl.x_of(left, l.t_in);
            let x1 = app.tl.x_of(left, l.t_out.unwrap_or(app.scene.duration));
            if (pos.x - x0).abs() < 5.0 {
                return Hit::Bar(i, Edge::In);
            }
            if (pos.x - x1).abs() < 5.0 {
                return Hit::Bar(i, Edge::Out);
            }
            if pos.x > x0 && pos.x < x1 {
                return Hit::Bar(i, Edge::Body);
            }
        }
        Hit::Empty
    };

    let (pressed, released, down, ptr, mods, dbl) =
        ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_released(), i.pointer.primary_down(), i.pointer.interact_pos(), i.modifiers, i.pointer.button_double_clicked(egui::PointerButton::Primary)));

    if pressed {
        if let Some(pos) = ptr.filter(|p| area.contains(*p) && resp.hovered()) {
            let h = hit_at(app, pos);
            match h.clone() {
                Hit::Ruler => {
                    app.tl.drag = Some(TlDrag::Scrub);
                }
                Hit::Keys(ks) => {
                    if dbl {
                        if let Some(t) = keys::track(&app.scene, ks[0].layer, ks[0].prop).map(|tr| tr.time(ks[0].idx)) {
                            app.t = t;
                            app.playing = None;
                        }
                    }
                    if mods.shift {
                        let all_in = ks.iter().all(|k| app.tl.sel.contains(k));
                        if all_in {
                            app.tl.sel.retain(|k| !ks.contains(k));
                        } else {
                            for k in &ks {
                                if !app.tl.sel.contains(k) {
                                    app.tl.sel.push(*k);
                                }
                            }
                        }
                    } else if !ks.iter().all(|k| app.tl.sel.contains(k)) {
                        app.tl.sel = ks.clone();
                    }
                    app.tl.curve = Some(ks[0]);
                    if ks[0].layer != CAMERA {
                        app.selected = Some(ks[0].layer);
                    }
                    let anchor = keys::track(&app.scene, ks[0].layer, ks[0].prop).map_or(0.0, |tr| tr.time(ks[0].idx));
                    let orig = app.tl.sel.iter().map(|k| keys::track(&app.scene, k.layer, k.prop).map_or(0.0, |tr| tr.time(k.idx))).collect();
                    app.tl.drag = Some(TlDrag::Keys { start_x: pos.x, anchor, orig, moved: false });
                }
                Hit::Bar(i, edge) => {
                    app.selected = Some(i);
                    if !app.scene.layers[i].locked {
                        app.tl.drag = Some(TlDrag::Layer { layer: i, start_x: pos.x, orig: Box::new(app.scene.layers[i].clone()), edge });
                    }
                }
                Hit::Toggle(RowKind::Camera) => app.tl.camera_expanded ^= true,
                Hit::Toggle(RowKind::Layer(i)) => {
                    let id = app.scene.layers[i].id.clone();
                    if !app.tl.expanded.remove(&id) {
                        app.tl.expanded.insert(id);
                    }
                }
                Hit::Eye(i) => {
                    app.scene.layers[i].hidden ^= true;
                    app.edited();
                }
                Hit::Lock(i) => crate::panels::layer_action(app, i, "lock"),
                Hit::KeyButton(i, prop) => toggle_key(app, i, prop),
                Hit::Label(RowKind::Layer(i)) | Hit::Label(RowKind::Prop(i, _)) if i != CAMERA => {
                    app.selected = Some(i);
                    if matches!(h, Hit::Label(RowKind::Layer(_))) {
                        app.tl.drag = Some(TlDrag::Reorder { from: i, start_y: pos.y, moved: false });
                    }
                    if dbl {
                        let id = app.scene.layers[i].id.clone();
                        if !app.tl.expanded.remove(&id) {
                            app.tl.expanded.insert(id);
                        }
                    }
                }
                Hit::Label(_) => app.selected = None,
                Hit::Empty | Hit::Toggle(_) => {
                    if pos.x >= left {
                        app.tl.drag = Some(TlDrag::Marquee { start: pos, add: mods.shift });
                    }
                }
            }
        }
    }

    // ---------------- dragging
    app.tl.snap_line = None;
    app.tl.scrubbing = false;
    let snap_on = app.snap && !mods.command;
    if let (Some(pos), true) = (ptr, down) {
        let pps = app.tl.pps;
        match app.tl.drag.take() {
            Some(TlDrag::Scrub) => {
                let t = app.tl.t_of(left, pos.x);
                let (t, s) = snap(app, t, &[], pps, snap_on && mods.shift);
                app.t = t;
                app.playing = None;
                app.tl.snap_line = s;
                app.tl.scrubbing = true;
                app.tl.drag = Some(TlDrag::Scrub);
            }
            Some(TlDrag::Keys { start_x, anchor, orig, mut moved }) => {
                if (pos.x - start_x).abs() > 2.0 || moved {
                    moved = true;
                    let sel = app.tl.sel.clone();
                    let (na, s) = snap(app, anchor + (pos.x - start_x) / pps, &sel, pps, snap_on);
                    app.tl.snap_line = s;
                    let delta = na - anchor;
                    let dur = app.scene.duration;
                    let fps = app.scene.fps;
                    for (k, o) in sel.iter().zip(&orig) {
                        if let Some(tr) = keys::track_mut(&mut app.scene, k.layer, k.prop) {
                            if k.idx < tr.len() {
                                let nt = (((o + delta) * fps).round() / fps).clamp(0.0, dur);
                                tr.set_time(k.idx, if s.is_some() && (o - anchor).abs() < 1e-5 { na } else { nt });
                            }
                        }
                    }
                    // re-sort touched tracks and follow the keys to their new indices
                    let mut touched: Vec<(usize, PropId)> = sel.iter().map(|k| (k.layer, k.prop)).collect();
                    touched.dedup();
                    for (layer, prop) in touched {
                        if let Some(tr) = keys::track_mut(&mut app.scene, layer, prop) {
                            let map = tr.sort_map();
                            for k in app.tl.sel.iter_mut().filter(|k| k.layer == layer && k.prop == prop) {
                                k.idx = map[k.idx];
                            }
                            if let Some(c) = app.tl.curve.as_mut().filter(|c| c.layer == layer && c.prop == prop) {
                                if c.idx < map.len() {
                                    c.idx = map[c.idx];
                                }
                            }
                        }
                    }
                    app.edited();
                }
                app.tl.drag = Some(TlDrag::Keys { start_x, anchor, orig, moved });
            }
            Some(TlDrag::Layer { layer, start_x, orig, edge }) => {
                let d_raw = (pos.x - start_x) / pps;
                let dur = app.scene.duration;
                let fd = app.frame_dt();
                let mut l = (*orig).clone();
                match edge {
                    Edge::Body => {
                        let (nt, s) = snap(app, orig.t_in + d_raw, &[], pps, snap_on);
                        app.tl.snap_line = s;
                        let d = nt - orig.t_in;
                        l.t_in = (orig.t_in + d).max(0.0);
                        l.t_out = orig.t_out.map(|o| o + d);
                        shift_layer(&mut l, d);
                    }
                    Edge::In => {
                        let (nt, s) = snap(app, orig.t_in + d_raw, &[], pps, snap_on);
                        app.tl.snap_line = s;
                        l.t_in = nt.clamp(0.0, orig.t_out.unwrap_or(dur) - fd);
                    }
                    Edge::Out => {
                        let (nt, s) = snap(app, orig.t_out.unwrap_or(dur) + d_raw, &[], pps, snap_on);
                        app.tl.snap_line = s;
                        let o = nt.clamp(orig.t_in + fd, dur);
                        l.t_out = if o >= dur - 1e-4 { None } else { Some(o) };
                    }
                }
                if layer < app.scene.layers.len() {
                    app.scene.layers[layer] = l;
                    app.edited();
                }
                app.tl.drag = Some(TlDrag::Layer { layer, start_x, orig, edge });
            }
            Some(TlDrag::Reorder { from, start_y, mut moved }) => {
                moved |= (pos.y - start_y).abs() > 4.0;
                if moved {
                    if let Some(j) = reorder_target(&rows, pos.y) {
                        let r = rows.iter().find(|r| r.kind == RowKind::Layer(j)).unwrap();
                        let y = if j > from { r.y } else { r.y + r.h };
                        p.line_segment([pos2(area.min.x, y), pos2(area.max.x, y)], Stroke::new(2.0f32, ACCENT));
                    }
                }
                app.tl.drag = Some(TlDrag::Reorder { from, start_y, moved });
            }
            Some(TlDrag::Marquee { start, add }) => {
                let r = Rect::from_two_pos(start, pos);
                p.rect(r, 0.0, Color32::from_rgba_unmultiplied(232, 140, 64, 24), Stroke::new(1.0f32, ACCENT), egui::StrokeKind::Middle);
                app.tl.drag = Some(TlDrag::Marquee { start, add });
            }
            None => {}
        }
    }
    if released || !down {
        if let (Some(TlDrag::Reorder { from, moved: true, .. }), Some(pos)) = (&app.tl.drag, ptr) {
            let from = *from;
            if let Some(j) = reorder_target(&rows, pos.y) {
                crate::panels::layer_action(app, from, &format!("move:{j}"));
            }
            app.tl.drag = None;
        }
        if let Some(TlDrag::Marquee { start, add }) = app.tl.drag.take() {
            if let Some(pos) = ptr {
                let r = Rect::from_two_pos(start, pos);
                if !add {
                    app.tl.sel.clear();
                }
                if r.width() > 3.0 || r.height() > 3.0 {
                    for row in &rows {
                        let cy = row.y + row.h / 2.0;
                        if cy < r.min.y || cy > r.max.y || matches!(row.kind, RowKind::Layer(i) if app.tl.expanded.contains(&app.scene.layers[i].id)) {
                            continue;
                        }
                        for (t, ks, _) in row_keys(app, row.kind) {
                            let x = app.tl.x_of(left, t);
                            if x >= r.min.x && x <= r.max.x {
                                for k in ks {
                                    if !app.tl.sel.contains(&k) {
                                        app.tl.sel.push(k);
                                    }
                                }
                            }
                        }
                    }
                } else if pos.y >= rows_top {
                    app.tl.curve = None;
                }
            }
        }
        app.tl.drag = None;
    }
    app.interacting |= app.tl.scrubbing;

    // context menu
    if resp.secondary_clicked() {
        app.tl.ctx_hit = ptr.map(|p| hit_at(app, p));
        if let Some(Hit::Keys(ks)) = &app.tl.ctx_hit {
            if !ks.iter().all(|k| app.tl.sel.contains(k)) {
                app.tl.sel = ks.clone();
            }
        }
    }
    resp.context_menu(|ui| context_menu(app, ui));

    // keyboard
    if (resp.hovered() || !app.tl.sel.is_empty()) && !ui.ctx().wants_keyboard_input() {
        use egui::{Key, Modifiers};
        let (del, copy, pastek, kall, esc) = ui.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::Delete) || i.consume_key(Modifiers::NONE, Key::Backspace),
                i.consume_key(Modifiers::COMMAND, Key::C),
                i.consume_key(Modifiers::COMMAND, Key::V),
                i.consume_key(Modifiers::NONE, Key::K),
                i.key_pressed(Key::Escape),
            )
        });
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::D)) {
            if let Some(i) = app.selected {
                crate::panels::layer_action(app, i, "dup");
            }
        }
        if del && !app.tl.sel.is_empty() {
            delete_selected(app);
        }
        if copy && !app.tl.sel.is_empty() {
            copy_selected(app);
        }
        if pastek && !app.tl.clip.is_empty() {
            paste(app);
        }
        if kall {
            key_all(app);
        }
        if esc {
            app.tl.sel.clear();
        }
    }

    // ---------------- paint
    paint(app, &p, area, left, rows_top, &rows);
    crate::audio::paint_rows(app, &p, area, left, area.min.y + RULER_H);
}

/// The layer whose row is under y (a property row counts as its layer).
fn reorder_target(rows: &[Row], y: f32) -> Option<usize> {
    let r = rows.iter().find(|r| y >= r.y && y < r.y + r.h).or_else(|| rows.iter().rev().find(|r| matches!(r.kind, RowKind::Layer(_))).filter(|r| y >= r.y))?;
    match r.kind {
        RowKind::Layer(j) | RowKind::Prop(j, _) if j != CAMERA => Some(j),
        _ => None,
    }
}

fn toggle_key(app: &mut App, layer: usize, prop: PropId) {
    let t = app.quantize(app.t);
    let eps = app.frame_dt() * 0.5;
    let Some(tr) = keys::track_mut(&mut app.scene, layer, prop) else { return };
    let mut at = None;
    for i in 0..tr.len() {
        if (tr.time(i) - t).abs() <= eps && tr.len() > 1 {
            at = Some(i);
        }
    }
    match at {
        Some(i) => tr.remove(i),
        None => {
            // duplicate the current value as a key: go through json to stay type-erased
            let cur = serde_json::json!({ "t": t, "v": serde_json::Value::Null });
            let _ = cur;
            insert_current(app, layer, prop, t, eps);
        }
    }
    if layer != CAMERA {
        let id = app.scene.layers[layer].id.clone();
        app.tl.expanded.insert(id);
    }
    app.edited();
}

fn insert_current(app: &mut App, layer: usize, prop: PropId, t: f32, eps: f32) {
    use cutout_core::anim::Track;
    fn add<T: cutout_core::anim::Lerp + PartialEq>(tr: &mut Track<T>, t: f32, eps: f32) {
        let v = tr.eval(t);
        if !tr.is_animated() && tr.keys[0].t == 0.0 && t > eps {
            tr.keys[0].ease = Ease::Smooth;
        }
        tr.add_key(t, v, eps, Ease::Smooth);
    }
    if layer == CAMERA {
        match prop {
            PropId::Zoom => add(&mut app.scene.camera.zoom, t, eps),
            PropId::Focus => {
                if let Some(f) = &mut app.scene.camera.focus {
                    add(f, t, eps)
                }
            }
            _ => {}
        }
        return;
    }
    let l = &mut app.scene.layers[layer];
    let tr = &mut l.transform;
    match prop {
        PropId::Position => add(&mut tr.position, t, eps),
        PropId::Scale => add(&mut tr.scale, t, eps),
        PropId::Rotation => add(&mut tr.rotation, t, eps),
        PropId::Opacity => add(&mut tr.opacity, t, eps),
        PropId::Anchor => add(&mut tr.anchor, t, eps),
        PropId::Z => add(&mut tr.z, t, eps),
        PropId::Value => {
            if let LayerKind::Text(tx) = &mut l.kind {
                if let Some(v) = &mut tx.value {
                    add(v, t, eps)
                }
            }
        }
        _ => {}
    }
}

fn context_menu(app: &mut App, ui: &mut egui::Ui) {
    match app.tl.ctx_hit.clone() {
        Some(Hit::Keys(_)) => {
            ui.label(egui::RichText::new(format!("{} keys", app.tl.sel.len())).weak());
            for e in Ease::NAMED {
                if ui.button(e.label()).clicked() {
                    set_ease_selected(app, e);
                    ui.close_menu();
                }
            }
            if ui.button("Edit curve…").clicked() {
                app.tl.show_curve = true;
                app.tl.curve = app.tl.sel.first().copied();
                ui.close_menu();
            }
            ui.separator();
            if ui.button("Copy  ⌘C").clicked() {
                copy_selected(app);
                ui.close_menu();
            }
            if ui.button("Delete  ⌫").clicked() {
                delete_selected(app);
                ui.close_menu();
            }
        }
        Some(Hit::Bar(i, _)) | Some(Hit::Label(RowKind::Layer(i))) if i < app.scene.layers.len() => {
            if ui.button("Start layer at playhead").clicked() {
                let t = app.quantize(app.t);
                let d = t - app.scene.layers[i].t_in;
                let l = &mut app.scene.layers[i];
                l.t_in = t;
                l.t_out = l.t_out.map(|o| o + d);
                shift_layer(l, d);
                app.edited();
                ui.close_menu();
            }
            if ui.button("Trim end to playhead").clicked() {
                let t = app.quantize(app.t);
                if t > app.scene.layers[i].t_in {
                    app.scene.layers[i].t_out = Some(t);
                    app.edited();
                }
                ui.close_menu();
            }
            if ui.button("Key all at playhead  K").clicked() {
                app.selected = Some(i);
                key_all(app);
                ui.close_menu();
            }
            ui.separator();
            if ui.button("Duplicate").clicked() {
                crate::panels::layer_action(app, i, "dup");
                ui.close_menu();
            }
            if ui.button("Delete layer").clicked() {
                crate::panels::layer_action(app, i, "del");
                ui.close_menu();
            }
        }
        _ => {
            if ui.add_enabled(!app.tl.clip.is_empty(), egui::Button::new("Paste keys at playhead  ⌘V")).clicked() {
                paste(app);
                ui.close_menu();
            }
            if ui.button("Fit timeline").clicked() {
                app.tl.pps = 0.0;
                ui.close_menu();
            }
        }
    }
}

fn disclosure(p: &egui::Painter, c: Pos2, open: bool) {
    let pts = if open { vec![c + vec2(-4.0, -2.5), c + vec2(4.0, -2.5), c + vec2(0.0, 3.0)] } else { vec![c + vec2(-2.5, -4.0), c + vec2(3.0, 0.0), c + vec2(-2.5, 4.0)] };
    p.add(egui::Shape::convex_polygon(pts, Color32::from_gray(150), Stroke::NONE));
}

fn paint(app: &App, p: &egui::Painter, area: Rect, left: f32, rows_top: f32, rows: &[Row]) {
    let tl = &app.tl;
    let bg = Color32::from_rgb(24, 24, 27);
    p.rect_filled(area, 0.0, bg);
    let dur = app.scene.duration;
    let x_end = tl.x_of(left, dur);
    // beyond the end
    if x_end < area.max.x {
        p.rect_filled(Rect::from_min_max(pos2(x_end.max(left), area.min.y), area.max), 0.0, Color32::from_rgb(18, 18, 20));
    }
    let font = egui::FontId::proportional(12.5);
    let small = egui::FontId::proportional(10.5);
    let mono = egui::FontId::monospace(10.5);
    let rows_clip = Rect::from_min_max(pos2(area.min.x, rows_top), area.max);
    let pr = p.with_clip_rect(rows_clip);

    for row in rows {
        if row.y + row.h < rows_top || row.y > area.max.y {
            continue;
        }
        let r = Rect::from_min_size(pos2(area.min.x, row.y), vec2(area.width(), row.h));
        let cy = row.y + row.h / 2.0;
        let selected = match row.kind {
            RowKind::Layer(i) | RowKind::Prop(i, _) => app.selected == Some(i),
            _ => false,
        };
        let row_bg = match row.kind {
            RowKind::Prop(..) => Color32::from_rgb(28, 28, 31),
            _ if selected => Color32::from_rgb(44, 40, 38),
            _ => Color32::from_rgb(33, 33, 36),
        };
        pr.rect_filled(r, 0.0, row_bg);
        pr.line_segment([pos2(area.min.x, row.y + row.h), pos2(area.max.x, row.y + row.h)], Stroke::new(1.0f32, Color32::from_rgb(22, 22, 24)));
        let lx = area.min.x;
        match row.kind {
            RowKind::Camera => {
                disclosure(&pr, pos2(lx + 12.0, cy), tl.camera_expanded);
                pr.text(pos2(lx + 44.0, cy), egui::Align2::LEFT_CENTER, "🎥  Camera", font.clone(), Color32::from_rgb(170, 200, 160));
                let x0 = tl.x_of(left, 0.0).max(left);
                pr.rect_filled(Rect::from_min_max(pos2(x0, row.y + 5.0), pos2(x_end.min(area.max.x), row.y + row.h - 5.0)), 3.0, CAMERA_COL.gamma_multiply(0.45));
            }
            RowKind::Layer(i) => {
                let l = &app.scene.layers[i];
                let exp = tl.expanded.contains(&l.id);
                disclosure(&pr, pos2(lx + 12.0, cy), exp);
                let dim = Color32::from_gray(150);
                pr.text(pos2(lx + 30.0, cy), egui::Align2::CENTER_CENTER, if l.hidden { "○" } else { "●" }, small.clone(), if l.hidden { Color32::from_gray(80) } else { dim });
                pr.text(pos2(lx + 48.0, cy), egui::Align2::CENTER_CENTER, if l.locked { "🔒" } else { "·" }, small.clone(), if l.locked { dim } else { Color32::from_gray(70) });
                let col = if l.hidden { Color32::DARK_GRAY } else if selected { Color32::WHITE } else { Color32::from_gray(210) };
                pr.text(pos2(lx + 66.0, cy), egui::Align2::CENTER_CENTER, crate::panels::type_icon(l), font.clone(), type_color(l).gamma_multiply(1.6));
                pr.text(pos2(lx + 80.0, cy), egui::Align2::LEFT_CENTER, &l.id, font.clone(), col);
                // in/out bar
                let x0 = tl.x_of(left, l.t_in).max(left);
                let x1 = tl.x_of(left, l.t_out.unwrap_or(dur)).min(area.max.x);
                if x1 > x0 {
                    let br = Rect::from_min_max(pos2(x0, row.y + 4.0), pos2(x1, row.y + row.h - 4.0));
                    let c = type_color(l).gamma_multiply(if selected { 0.95 } else { 0.6 });
                    pr.rect_filled(br, 3.0, c);
                    if selected {
                        pr.rect_stroke(br, 3.0, Stroke::new(1.0f32, Color32::from_rgb(255, 210, 170)), egui::StrokeKind::Inside);
                    }
                    let edge = Color32::from_white_alpha(70);
                    pr.line_segment([pos2(x0 + 1.5, br.min.y + 3.0), pos2(x0 + 1.5, br.max.y - 3.0)], Stroke::new(2.0f32, edge));
                    pr.line_segment([pos2(x1 - 1.5, br.min.y + 3.0), pos2(x1 - 1.5, br.max.y - 3.0)], Stroke::new(2.0f32, edge));
                    // icon and name on the clip, kept in view when it starts off-screen
                    let tc = pr.with_clip_rect(br.shrink2(vec2(5.0, 0.0)).intersect(pr.clip_rect()));
                    let tx = x0.max(left) + 8.0;
                    let txt = if l.hidden { Color32::from_white_alpha(90) } else { Color32::from_white_alpha(225) };
                    tc.text(pos2(tx, cy), egui::Align2::LEFT_CENTER, format!("{}  {}", crate::panels::type_icon(l), l.id), small.clone(), txt);
                }
            }
            RowKind::Prop(i, prop) => {
                let Some(tr) = keys::track(&app.scene, i, prop) else { continue };
                let animated = tr.len() > 1;
                let at_key = (0..tr.len()).any(|k| animated && (tr.time(k) - app.t).abs() < 0.5 / app.scene.fps);
                let kc = if animated { ACCENT } else { Color32::from_gray(100) };
                diamond(&pr, pos2(lx + 40.0, cy), 4.5, Ease::Smooth, if at_key { kc } else { row_bg }, Stroke::new(1.0f32, kc));
                pr.text(pos2(lx + 56.0, cy), egui::Align2::LEFT_CENTER, prop.label(), small.clone(), Color32::from_gray(190));
                pr.text(pos2(left - 8.0, cy), egui::Align2::RIGHT_CENTER, tr.value_text(app.t), mono.clone(), Color32::from_gray(130));
                if animated {
                    let xa = tl.x_of(left, tr.time(0)).max(left);
                    let xb = tl.x_of(left, tr.time(tr.len() - 1)).min(area.max.x);
                    if xb > xa {
                        pr.line_segment([pos2(xa, cy), pos2(xb, cy)], Stroke::new(1.0f32, Color32::from_rgb(80, 70, 60)));
                    }
                }
            }
        }
        // keys
        let r_key = if matches!(row.kind, RowKind::Prop(..)) { 5.5 } else { 4.5 };
        let kclip = pr.with_clip_rect(Rect::from_min_max(pos2(left - 6.0, rows_top), area.max));
        for (t, ks, ease) in row_keys(app, row.kind) {
            let x = tl.x_of(left, t);
            if x < left - 6.0 || x > area.max.x + 6.0 {
                continue;
            }
            let sel = ks.iter().any(|k| tl.sel.contains(k));
            let fill = if sel { ACCENT } else if matches!(row.kind, RowKind::Prop(..)) { Color32::from_gray(215) } else { Color32::from_gray(160) };
            let stroke = Stroke::new(1.0f32, if sel { Color32::WHITE } else { Color32::from_gray(40) });
            diamond(&kclip, pos2(x, cy), r_key, ease, fill, stroke);
        }
    }
    // label column divider
    p.line_segment([pos2(left, area.min.y), pos2(left, area.max.y)], Stroke::new(1.0f32, Color32::from_rgb(50, 50, 55)));

    // ruler
    let ruler = Rect::from_min_max(area.min, pos2(area.max.x, area.min.y + RULER_H));
    p.rect_filled(ruler, 0.0, Color32::from_rgb(36, 36, 40));
    let fps = app.scene.fps;
    let f = (app.t * fps).round() as i64;
    p.text(pos2(area.min.x + 10.0, ruler.center().y), egui::Align2::LEFT_CENTER, format!("{:02}:{:05.2}   f {f}", (app.t / 60.0) as i32, app.t % 60.0), egui::FontId::monospace(12.0), ACCENT);
    let steps = [1.0 / fps, 2.0 / fps, 5.0 / fps, 10.0 / fps, 0.5, 1.0, 2.0, 5.0, 10.0, 30.0, 60.0];
    let major = steps.iter().copied().find(|s| s * tl.pps >= 70.0).unwrap_or(60.0);
    let minor = steps.iter().copied().rev().find(|s| *s < major && s * tl.pps >= 9.0).unwrap_or(major);
    let t0 = tl.t_of(left, left).max(0.0);
    let t1 = tl.t_of(left, area.max.x).min(dur);
    let rp = p.with_clip_rect(Rect::from_min_max(pos2(left, area.min.y), area.max));
    let mut t = (t0 / minor).floor() * minor;
    while t <= t1 + 1e-6 {
        let x = tl.x_of(left, t);
        let is_major = ((t / major).round() * major - t).abs() < 1e-4;
        let h = if is_major { 10.0 } else { 5.0 };
        rp.line_segment([pos2(x, ruler.max.y - h), pos2(x, ruler.max.y)], Stroke::new(1.0f32, Color32::from_gray(if is_major { 150 } else { 90 })));
        if is_major {
            let tr = (t * 1000.0).round() / 1000.0;
            let label = if major < 0.5 { format!("{}f", (t * fps).round() as i64) } else if (tr - tr.round()).abs() < 1e-3 { format!("{:.0}s", tr.round()) } else { format!("{tr:.1}s") };
            rp.text(pos2(x + 3.0, ruler.min.y + 2.0), egui::Align2::LEFT_TOP, label, small.clone(), Color32::from_gray(170));
            // faint grid through the rows
            rp.line_segment([pos2(x, rows_top), pos2(x, area.max.y)], Stroke::new(1.0f32, Color32::from_white_alpha(7)));
        }
        t += minor;
    }
    // snap line
    if let Some(s) = tl.snap_line {
        let x = tl.x_of(left, s);
        rp.line_segment([pos2(x, area.min.y), pos2(x, area.max.y)], Stroke::new(1.0f32, Color32::from_rgb(255, 70, 200)));
    }
    // playhead
    let x = tl.x_of(left, app.t);
    if x >= left {
        rp.line_segment([pos2(x, area.min.y), pos2(x, area.max.y)], Stroke::new(1.5f32, ACCENT));
        rp.add(egui::Shape::convex_polygon(
            vec![pos2(x - 6.0, area.min.y), pos2(x + 6.0, area.min.y), pos2(x + 6.0, area.min.y + 10.0), pos2(x, area.min.y + 16.0), pos2(x - 6.0, area.min.y + 10.0)],
            ACCENT,
            Stroke::NONE,
        ));
    }
}

// ---------------------------------------------------------------- curve editor

fn curve_window(app: &mut App, ctx: &egui::Context) {
    if !app.tl.show_curve {
        return;
    }
    let mut open = true;
    egui::Window::new("Ease curve").open(&mut open).resizable(false).default_pos(ctx.screen_rect().right_bottom() - vec2(620.0, 640.0)).show(ctx, |ui| {
        let Some(k) = app.tl.curve else {
            ui.label("Select a key in the timeline.");
            return;
        };
        let Some(tr) = keys::track(&app.scene, k.layer, k.prop) else {
            ui.label("Select a key in the timeline.");
            return;
        };
        if k.idx + 1 >= tr.len() {
            ui.label("The last key has no move after it.\nSelect an earlier key.");
            return;
        }
        let (t0, t1) = (tr.time(k.idx), tr.time(k.idx + 1));
        let ease = tr.ease(k.idx);
        let who = if k.layer == CAMERA { "camera".to_string() } else { app.scene.layers.get(k.layer).map_or(String::new(), |l| l.id.clone()) };
        ui.label(format!("{who} · {} · {:.2}s → {:.2}s ({:.0} frames)", k.prop.label(), t0, t1, (t1 - t0) * app.scene.fps));
        ui.label(egui::RichText::new(format!("{}  →  {}", tr.value_text(t0), tr.value_text(t1))).monospace().weak());
        let size = vec2(260.0, 260.0);
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 4.0, Color32::from_rgb(20, 20, 22));
        // y from -0.4 to 1.4 so overshoot is visible
        let inner = rect.shrink(14.0);
        let to = |x: f32, y: f32| pos2(inner.min.x + x * inner.width(), inner.max.y - (y + 0.4) / 1.8 * inner.height());
        let from = |q: Pos2| ((q.x - inner.min.x) / inner.width(), (inner.max.y - q.y) / inner.height() * 1.8 - 0.4);
        for y in [0.0, 1.0] {
            p.line_segment([to(0.0, y), to(1.0, y)], Stroke::new(1.0f32, Color32::from_gray(60)));
        }
        p.line_segment([to(0.0, -0.4), to(0.0, 1.4)], Stroke::new(1.0f32, Color32::from_gray(45)));
        p.line_segment([to(1.0, -0.4), to(1.0, 1.4)], Stroke::new(1.0f32, Color32::from_gray(45)));
        let pts: Vec<Pos2> = (0..=80).map(|i| i as f32 / 80.0).map(|x| to(x, ease.apply(x))).collect();
        p.add(egui::Shape::line(pts, Stroke::new(2.0f32, ACCENT)));
        // playhead position within this move
        if app.t > t0 && app.t < t1 {
            let u = (app.t - t0) / (t1 - t0);
            p.circle_filled(to(u, ease.apply(u)), 3.5, Color32::WHITE);
        }
        let mut new_ease = None;
        if let Some(h) = ease.handles() {
            let h1 = to(h[0], h[1]);
            let h2 = to(h[2], h[3]);
            p.line_segment([to(0.0, 0.0), h1], Stroke::new(1.0f32, Color32::from_gray(140)));
            p.line_segment([to(1.0, 1.0), h2], Stroke::new(1.0f32, Color32::from_gray(140)));
            p.circle(h1, 6.0, Color32::from_rgb(40, 40, 44), Stroke::new(1.5f32, Color32::WHITE));
            p.circle(h2, 6.0, Color32::from_rgb(40, 40, 44), Stroke::new(1.5f32, Color32::WHITE));
            let id = ui.id().with("curve_handle");
            if resp.drag_started() {
                if let Some(pp) = resp.interact_pointer_pos() {
                    let which = if pp.distance(h1) <= pp.distance(h2) { 1u8 } else { 2u8 };
                    ui.data_mut(|d| d.insert_temp(id, which));
                }
            }
            if resp.dragged() {
                if let Some(pp) = resp.interact_pointer_pos() {
                    let which: u8 = ui.data(|d| d.get_temp(id)).unwrap_or(1);
                    let (x, y) = from(pp);
                    let mut nh = h;
                    let (x, y) = (x.clamp(0.0, 1.0), (y * 100.0).round() / 100.0);
                    let x = (x * 100.0).round() / 100.0;
                    if which == 1 {
                        nh[0] = x;
                        nh[1] = y;
                    } else {
                        nh[2] = x;
                        nh[3] = y;
                    }
                    new_ease = Some(Ease::Bezier(nh));
                }
            }
        }
        ui.horizontal_wrapped(|ui| {
            for e in Ease::NAMED {
                if ui.selectable_label(ease == e, e.label()).clicked() {
                    new_ease = Some(e);
                }
            }
        });
        if let Ease::Bezier(h) = ease {
            ui.label(egui::RichText::new(format!("cubic-bezier({:.2}, {:.2}, {:.2}, {:.2})", h[0], h[1], h[2], h[3])).monospace().weak());
        }
        if let Some(e) = new_ease {
            // apply to every selected key (and this one)
            let mut targets = app.tl.sel.clone();
            if !targets.contains(&k) {
                targets.push(k);
            }
            for kr in targets {
                if let Some(tr) = keys::track_mut(&mut app.scene, kr.layer, kr.prop) {
                    if kr.idx < tr.len() {
                        tr.set_ease(kr.idx, e);
                    }
                }
            }
            app.edited();
        }
    });
    if !open {
        app.tl.show_curve = false;
    }
}
