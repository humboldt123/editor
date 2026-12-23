//! The timeline. Rows are tracks (V1 at the bottom, drawn first); a track
//! holds clips (layers) that don't overlap in time. Tracks can sit in a named
//! group, which folds them under one row. A track opens into one row per
//! property with ◀ ◆ ▶ keyframe navigation. Keys drag with snapping to frames,
//! the playhead, other keys, clip edges, caption words and beats.

use crate::keys::{self, KeyRef, PropId, CAMERA};
use crate::{App, ACCENT};
use cutout_core::anim::Ease;
use cutout_core::{Layer, LayerKind};
use eframe::egui::{self, pos2, vec2, Color32, Pos2, Rect, Sense, Stroke};
use egui_phosphor::regular as ph;
use std::collections::HashSet;

pub const HEAD_W: f32 = 196.0;
const RULER_H: f32 = 26.0;
const TRACK_H: f32 = 30.0;
const PROP_H: f32 = 22.0;
const GROUP_H: f32 = 26.0;
const SNAP_PX: f32 = 7.0;
/// Key strip inside a collapsed track: this far below the row top.
const KEY_DY: f32 = 22.0;

pub const T_SUBDUED: Color32 = Color32::from_rgb(125, 140, 146);
pub const T_DEFAULT: Color32 = Color32::from_rgb(202, 216, 222);

#[derive(Default)]
pub struct TlState {
    pub pps: f32,
    pub scroll_t: f32,
    pub scroll_y: f32,
    pub expanded: HashSet<u32>,
    pub collapsed: HashSet<String>,
    pub camera_expanded: bool,
    /// Selected keys.
    pub sel: Vec<KeyRef>,
    /// Selected clips (app.selected is the one the inspector shows).
    pub clips: Vec<usize>,
    drag: Option<TlDrag>,
    clip: Vec<(usize, PropId, f32, serde_json::Value)>,
    pub curve: Option<KeyRef>,
    pub show_curve: bool,
    ctx_hit: Option<Hit>,
    snap_line: Option<f32>,
    pub scrubbing: bool,
    rename: Option<(String, String)>,
    drop_track: Option<(u32, bool)>,
    /// Selected caption word (index into app.words).
    pub word: Option<usize>,
    /// Selected sound effect (index into scene.sounds).
    pub sound: Option<usize>,
    /// How long the clip being trimmed is, next to the pointer.
    readout: Option<(Pos2, String)>,
}

enum TlDrag {
    Scrub,
    Keys { start_x: f32, anchor: f32, orig: Vec<f32>, moved: bool },
    /// `orig` holds the dragged clips and their linked partners; `solo`: one
    /// clip picked (it may change track).
    /// `base` is the scene as it was picked up: every move starts from it.
    Clips { lead: usize, start: Pos2, start_t: f32, orig: Vec<(usize, Layer)>, base: Box<Base>, edge: Edge, moved: bool, solo: bool },
    /// The project's end, dragged in the ruler.
    End { moved: bool, start_x: f32 },
    Marquee { start: Pos2, add: bool },
    Track { from: u32, start_y: f32, moved: bool },
    Word { i: usize, edge: Edge, start_x: f32, orig: (f32, f32) },
    Sound { i: usize, start_x: f32, orig: f32 },
    /// A beat marker (index into scene.markers).
    Marker { i: usize, moved: bool, start_x: f32 },
}

struct Base {
    layers: Vec<Layer>,
    sounds: Vec<cutout_core::mix::Sound>,
    duration: f32,
}

#[derive(Clone, Copy, PartialEq)]
enum Edge {
    Body,
    In,
    Out,
}

#[derive(Clone, PartialEq)]
enum RowKind {
    Camera,
    CameraProp(PropId),
    Group(String),
    Track(u32),
    Prop(u32, PropId),
}

#[derive(Clone)]
enum Hit {
    Ruler,
    End,
    Marker(usize),
    Keys(Vec<KeyRef>),
    Clip(usize, Edge),
    Caret(RowKind),
    Eye(RowKind),
    Lock(RowKind),
    KeyNav(RowKind, i8),
    Head(RowKind),
    Word(usize, Edge),
    Sound(usize),
    Empty,
}

struct Row {
    kind: RowKind,
    y: f32,
    h: f32,
    indent: bool,
}

pub fn type_color(l: &Layer) -> Color32 {
    match l.kind {
        LayerKind::Image(_) => Color32::from_rgb(52, 110, 128),
        LayerKind::Text(_) => Color32::from_rgb(150, 104, 58),
        LayerKind::Solid(_) => Color32::from_rgb(92, 92, 100),
        LayerKind::Baked(_) => Color32::from_rgb(112, 82, 150),
        LayerKind::Shape(_) => Color32::from_rgb(64, 120, 84),
        LayerKind::Captions(_) => Color32::from_rgb(64, 84, 120),
        LayerKind::Comp(_) => Color32::from_rgb(140, 70, 96),
        LayerKind::Adjustment(_) => Color32::from_rgb(120, 120, 70),
        LayerKind::Group(_) => Color32::from_rgb(90, 90, 120),
        LayerKind::Shader(_) => Color32::from_rgb(130, 60, 140),
        LayerKind::Audio(_) => Color32::from_rgb(38, 112, 104),
    }
}
pub fn type_icon(l: &Layer) -> &'static str {
    match l.kind {
        LayerKind::Image(_) => ph::IMAGE,
        LayerKind::Text(_) => ph::TEXT_T,
        LayerKind::Solid(_) => ph::SQUARE,
        LayerKind::Baked(_) => ph::FILM_STRIP,
        LayerKind::Shape(_) => ph::BEZIER_CURVE,
        LayerKind::Captions(_) => ph::SUBTITLES,
        LayerKind::Comp(_) => ph::FILM_REEL,
        LayerKind::Adjustment(_) => ph::SLIDERS_HORIZONTAL,
        LayerKind::Group(_) => ph::FOLDER_SIMPLE,
        LayerKind::Shader(_) => ph::CODE,
        LayerKind::Audio(_) => ph::WAVEFORM,
    }
}
const CAMERA_COL: Color32 = Color32::from_rgb(72, 104, 66);

impl TlState {
    pub(crate) fn x_of(&self, left: f32, t: f32) -> f32 {
        left + (t - self.scroll_t) * self.pps
    }
    fn t_of(&self, left: f32, x: f32) -> f32 {
        self.scroll_t + (x - left) / self.pps
    }
}

fn clips_on(app: &App, track: u32) -> Vec<usize> {
    (0..app.scene.layers.len()).filter(|&i| app.scene.track_of(i) == track).collect()
}
fn group_of(app: &App, track: u32) -> Option<String> {
    clips_on(app, track).into_iter().find_map(|i| app.scene.layers[i].group.clone())
}
/// The clip a track row acts on: the selected one if it's on this track, else
/// the one under the playhead, else the first.
fn clip_for(app: &App, track: u32) -> Option<usize> {
    let c = clips_on(app, track);
    if let Some(s) = app.selected.filter(|s| c.contains(s)) {
        return Some(s);
    }
    c.iter().copied().find(|&i| app.scene.layers[i].visible_at(app.t) || (app.t >= app.scene.layers[i].t_in && app.t < app.scene.layers[i].end(app.scene.duration))).or(c.first().copied())
}
fn props_on(app: &App, track: u32) -> Vec<PropId> {
    let on = clips_on(app, track);
    if !on.is_empty() && on.iter().all(|&i| matches!(app.scene.layers[i].kind, LayerKind::Audio(_))) {
        // an audio track: its level is all there is to key
        return vec![PropId::AudioGain];
    }
    let mut v = vec![PropId::Position, PropId::Scale, PropId::Rotation, PropId::Opacity, PropId::Anchor, PropId::Z];
    if clips_on(app, track).iter().any(|&i| keys::props_of(&app.scene.layers[i]).contains(&PropId::Value)) {
        v.push(PropId::Value);
    }
    // 3D turn rows only for tracks that use them
    let clips = clips_on(app, track);
    let tr_of = |i: usize| &app.scene.layers[i].transform;
    if clips.iter().any(|&i| tr_of(i).yaw.keys.iter().chain(&tr_of(i).pitch.keys).any(|k| k.v != 0.0)) {
        v.extend([PropId::Yaw, PropId::Pitch]);
    }
    // then whatever else the clips have: highlight sweeps (image or text),
    // typewriter, tail, stretch, trim, points, shadow, glow
    for &i in &clips {
        for p in keys::props_of(&app.scene.layers[i]) {
            if !matches!(p, PropId::Yaw | PropId::Pitch) && !v.contains(&p) {
                v.push(p);
            }
        }
    }
    v
}
fn group_tracks(app: &App, name: &str) -> Vec<u32> {
    (0..app.scene.track_count()).filter(|&t| group_of(app, t).as_deref() == Some(name)).collect()
}

fn rows(app: &App, top: f32) -> Vec<Row> {
    let tl = &app.tl;
    let mut v = vec![];
    let mut y = top - tl.scroll_y;
    let push = |v: &mut Vec<Row>, kind: RowKind, h: f32, indent: bool, y: &mut f32| {
        v.push(Row { kind, y: *y, h, indent });
        *y += h;
    };
    push(&mut v, RowKind::Camera, TRACK_H, false, &mut y);
    if tl.camera_expanded {
        for p in keys::camera_props(&app.scene) {
            push(&mut v, RowKind::CameraProp(p), PROP_H, false, &mut y);
        }
    }
    let mut last_group: Option<String> = None;
    for t in (0..app.scene.track_count()).rev() {
        if clips_on(app, t).is_empty() {
            continue;
        }
        let g = group_of(app, t);
        if g.is_some() && g != last_group {
            push(&mut v, RowKind::Group(g.clone().unwrap()), GROUP_H, false, &mut y);
        }
        last_group = g.clone();
        if g.as_ref().map_or(false, |g| tl.collapsed.contains(g)) {
            continue;
        }
        push(&mut v, RowKind::Track(t), TRACK_H, g.is_some(), &mut y);
        if tl.expanded.contains(&t) {
            for p in props_on(app, t) {
                push(&mut v, RowKind::Prop(t, p), PROP_H, g.is_some(), &mut y);
            }
        }
    }
    v
}

/// Keys drawn on a row: (time, the keys at that time, ease of the first).
fn row_keys(app: &App, kind: &RowKind) -> Vec<(f32, Vec<KeyRef>, Ease)> {
    let mut out: Vec<(f32, Vec<KeyRef>, Ease)> = vec![];
    let props: Vec<(usize, PropId)> = match kind {
        RowKind::Camera => keys::camera_props(&app.scene).into_iter().map(|p| (CAMERA, p)).collect(),
        RowKind::CameraProp(p) => vec![(CAMERA, *p)],
        RowKind::Track(t) => clips_on(app, *t).into_iter().flat_map(|i| keys::props_of(&app.scene.layers[i]).into_iter().map(move |p| (i, p))).collect(),
        RowKind::Prop(t, p) => clips_on(app, *t).into_iter().map(|i| (i, *p)).collect(),
        RowKind::Group(_) => vec![],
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

fn key_y(row: &Row) -> f32 {
    match row.kind {
        RowKind::Track(_) => row.y + KEY_DY,
        _ => row.y + row.h / 2.0,
    }
}

/// AE-style key shapes: diamond linear, square hold, hourglass for eases.
fn key_shape(p: &egui::Painter, c: Pos2, r: f32, ease: Ease, fill: Color32, stroke: Stroke) {
    match ease {
        Ease::Hold => {
            p.rect(Rect::from_center_size(c, vec2(r * 1.5, r * 1.5)), 1.0, fill, stroke, egui::StrokeKind::Middle);
        }
        Ease::Linear => {
            p.add(egui::Shape::convex_polygon(vec![c + vec2(0.0, -r), c + vec2(r, 0.0), c + vec2(0.0, r), c + vec2(-r, 0.0)], fill, stroke));
        }
        _ => {
            // hourglass: two triangles meeting at the centre
            let w = r * 0.8;
            p.add(egui::Shape::convex_polygon(vec![c + vec2(-w, -r), c + vec2(w, -r), c], fill, stroke));
            p.add(egui::Shape::convex_polygon(vec![c, c + vec2(w, r), c + vec2(-w, r)], fill, stroke));
        }
    }
}

pub fn timeline(app: &mut App, ctx: &egui::Context) {
    // keep the clip selection in step with clicks on the stage
    match app.selected {
        Some(s) if !app.tl.clips.contains(&s) => app.tl.clips = vec![s],
        None => app.tl.clips.clear(),
        _ => {}
    }
    app.tl.clips.retain(|&i| i < app.scene.layers.len());
    egui::TopBottomPanel::bottom("timeline")
        .resizable(true)
        .default_height(320.0)
        .min_height(150.0)
        .frame(egui::Frame::new().fill(Color32::from_rgb(20, 24, 25)).stroke(Stroke::new(1.0f32, Color32::from_rgb(38, 43, 46))))
        .show(ctx, |ui| {
            toolbar(app, ui);
            let area = ui.available_rect_before_wrap();
            let resp = ui.allocate_rect(area, Sense::click_and_drag());
            body(app, ui, area, &resp);
        });
    curve_window(app, ctx);
}

pub fn icon_button(ui: &mut egui::Ui, icon: &str, tip: &str, enabled: bool) -> bool {
    // the tooltip shows on greyed-out buttons too, so you can see what they'd do
    ui.add_enabled(enabled, egui::Button::new(egui::RichText::new(icon).size(16.0)).min_size(vec2(26.0, 24.0)))
        .on_hover_text(tip)
        .on_disabled_hover_text(format!("{tip}\n(nothing selected for this yet)"))
        .clicked()
}
pub fn icon_toggle(ui: &mut egui::Ui, on: &mut bool, icon: &str, tip: &str) {
    let col = if *on { ACCENT } else { T_SUBDUED };
    if ui.add(egui::Button::new(egui::RichText::new(icon).size(16.0).color(col)).min_size(vec2(26.0, 24.0))).on_hover_text(tip).clicked() {
        *on ^= true;
    }
}
fn divider(ui: &mut egui::Ui) {
    ui.add_space(4.0);
    let (r, _) = ui.allocate_exact_size(vec2(1.0, 18.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, Color32::from_rgb(38, 43, 46));
    ui.add_space(4.0);
}

fn toolbar(app: &mut App, ui: &mut egui::Ui) {
    egui::Frame::new().inner_margin(egui::Margin::symmetric(8, 4)).fill(Color32::from_rgb(28, 33, 35)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if let Some(back) = app.comp_trail.last() {
                let name = back.file_stem().map_or(String::new(), |s| s.to_string_lossy().to_string());
                if ui.button(egui::RichText::new(format!("{}  {name}", ph::CARET_LEFT)).size(12.0)).on_hover_text("Back to the scene this comp is in (saves this one)").clicked() {
                    app.comp_back();
                }
                divider(ui);
            }
            ui.menu_button(egui::RichText::new(format!("{}  Add", ph::PLUS)).size(13.0), |ui| {
                if ui.button(format!("{}  Videos, photos, songs…  ⌘⇧I", ph::DOWNLOAD_SIMPLE)).on_hover_text("Or drop them on the window from Finder").clicked() {
                    ui.close_menu();
                    crate::import::pick(app);
                }
                ui.separator();
                if ui.button(format!("{}  Cutout image…", ph::IMAGE)).clicked() {
                    ui.close_menu();
                    crate::panels::add_image(app);
                }
                if ui.button(format!("{}  Audio…", ph::WAVEFORM)).on_hover_text("A sound file as a clip (sound-effects bus; the inspector changes it)").clicked() {
                    ui.close_menu();
                    crate::panels::add_audio(app);
                }
                if ui.button(format!("{}  Scene (comp)…", ph::FILM_REEL)).on_hover_text("Another scene drawn as one layer").clicked() {
                    ui.close_menu();
                    crate::panels::add_comp(app);
                }
                if ui.button(format!("{}  Text", ph::TEXT_T)).clicked() {
                    ui.close_menu();
                    crate::panels::add_layer(app, "text", r#"{"type":"text","text":"New text","font":"serif","size":72,"color":[250,247,238,255],"box":{"fill":[14,14,14,255],"pad":[28,12]}}"#);
                }
                if ui.button(format!("{}  Captions", ph::SUBTITLES)).on_hover_text("Word-by-word caption lines from the scene's words").clicked() {
                    ui.close_menu();
                    crate::captions_ui::add_captions(app);
                }
                if ui.button(format!("{}  Solid", ph::SQUARE)).clicked() {
                    ui.close_menu();
                    crate::panels::add_layer(app, "solid", r#"{"type":"solid","color":[214,52,40,255],"size":[400,400]}"#);
                }
                ui.menu_button(format!("{}  Shape", ph::BEZIER_CURVE), |ui| {
                    for (name, json) in crate::shape_ui::PRESETS {
                        if ui.button(*name).clicked() {
                            ui.close_menu();
                            crate::panels::add_layer(app, "shape", json);
                        }
                    }
                });
            });
            divider(ui);
            let has = app.selected.is_some();
            let many = app.tl.clips.len();
            let any = !app.scene.layers.is_empty();
            let words = |ui: &mut egui::Ui, icon: &str, name: &str, tip: &str| ui.add_enabled(any, egui::Button::new(egui::RichText::new(format!("{icon} {name}")).size(12.0)).min_size(vec2(0.0, 24.0))).on_hover_text(tip).clicked();
            if words(ui, ph::ARROW_LINE_RIGHT, "Trim start", "Cut away what's before the playhead (Q)") {
                trim_to_playhead(app, true);
            }
            if words(ui, ph::SCISSORS, "Split", "Split the clip at the playhead (S or ⌘B)") {
                if let Some(i) = clip_at_playhead(app) {
                    crate::panels::layer_action(app, i, "split");
                }
            }
            if words(ui, ph::ARROW_LINE_LEFT, "Trim end", "Cut away what's after the playhead (W)") {
                trim_to_playhead(app, false);
            }
            if icon_button(ui, ph::COPY, "Duplicate clip (⌘D)", has) {
                crate::panels::layer_action(app, app.selected.unwrap(), "dup");
            }
            if icon_button(ui, ph::TRASH, "Delete clip (⌫ when no keys are selected)", has) {
                delete_clips(app);
            }
            divider(ui);
            let linked = app.selected.is_some_and(|i| app.scene.layers[i].link.is_some());
            let (icon, tip) = if linked { (ph::LINK_BREAK, "Unlink the clip from its partners (⌘L)") } else { (ph::LINK, "Link the selected clips: they move, trim and split together (⌘L); hold ⌥ while dragging to move one") };
            if icon_button(ui, icon, tip, linked || many >= 2) {
                crate::panels::layer_action(app, app.selected.unwrap(), "link");
            }
            let sel = app.selected;
            let detached = sel.is_some_and(|i| cutout_core::link::detached_audio_of(&app.scene, i).is_some() || cutout_core::link::video_of(&app.scene, i).is_some());
            if detached {
                if icon_button(ui, ph::ARROWS_MERGE, "Reattach audio to its video (⌥⌘D)", true) {
                    crate::panels::layer_action(app, sel.unwrap(), "reattach");
                }
            } else if icon_button(ui, ph::ARROWS_SPLIT, "Detach audio: the video's sound on its own linked clip (⌥⌘D)", sel.is_some_and(|i| cutout_core::link::can_detach(&app.scene, &app.assets.root, i).is_ok())) {
                crate::panels::layer_action(app, sel.unwrap(), "detach");
            }
            divider(ui);
            if icon_button(ui, ph::FOLDER_SIMPLE_PLUS, "Group the selected clips' tracks (⌘G); shift-click clips to pick several", many >= 1) {
                group_selected(app);
            }
            let in_group = app.selected.map_or(false, |i| app.scene.layers[i].group.is_some());
            if icon_button(ui, ph::FOLDER_SIMPLE_MINUS, "Ungroup (⌘⇧G)", in_group) {
                ungroup_selected(app);
            }
            divider(ui);
            if icon_button(ui, ph::MAP_PIN, "Drop a beat marker at the playhead (B; tap it along with the music while it plays). Drag markers in the ruler, right-click one to delete it", true) {
                drop_marker(app);
            }
            if icon_button(ui, ph::DOTS_THREE_OUTLINE, "Spread the selected clips across the markers: each starts on one and lasts to the next", many >= 1 && !app.scene.markers.is_empty()) {
                spread_clips(app);
            }
            divider(ui);
            if icon_button(ui, ph::DIAMOND, "Key position, scale, rotation and opacity at the playhead (K)", has) {
                key_all(app);
            }
            if icon_button(ui, ph::BEZIER_CURVE, "Ease curve of the selected key", true) {
                app.tl.show_curve ^= true;
            }
            divider(ui);
            icon_toggle(ui, &mut app.snap, ph::MAGNET, "Snapping (hold ⌘ while dragging to skip)");
            icon_toggle(ui, &mut app.ripple, ph::ARROWS_IN_LINE_HORIZONTAL, "Close gaps: trimming, deleting or moving a clip on the main track moves the clips after it");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icon_button(ui, ph::FRAME_CORNERS, "Fit the whole scene", true) {
                    app.tl.pps = 0.0;
                }
                if icon_button(ui, ph::MAGNIFYING_GLASS_PLUS, "Zoom in (⌘ scroll or pinch)", true) {
                    app.tl.pps = (app.tl.pps * 1.5).min(4000.0);
                }
                if icon_button(ui, ph::MAGNIFYING_GLASS_MINUS, "Zoom out", true) {
                    app.tl.pps = (app.tl.pps / 1.5).max(8.0);
                }
                if !app.tl.sel.is_empty() {
                    ui.label(egui::RichText::new(format!("{} keys", app.tl.sel.len())).color(T_SUBDUED).size(11.0));
                }
            });
        });
    });
}

/// The clip a cut at the playhead means: the selected one if it's there,
/// else the main video's, else the topmost.
fn clip_at_playhead(app: &App) -> Option<usize> {
    let t = app.quantize(app.t);
    let s = &app.scene;
    let on = |i: usize| i < s.layers.len() && t > s.layers[i].t_in + 1e-4 && t < s.layers[i].end(s.duration) - 1e-4 && !s.layers[i].locked;
    if let Some(i) = app.selected.filter(|&i| on(i)) {
        return Some(i);
    }
    let main = cutout_core::cut::main_track(s);
    (0..s.layers.len()).filter(|&i| on(i)).max_by_key(|&i| (Some(s.track_of(i)) == main, s.track_of(i)))
}

/// Cut away everything before (or after) the playhead in the clip there.
pub fn trim_to_playhead(app: &mut App, start: bool) {
    let Some(i) = clip_at_playhead(app) else {
        app.status = "put the playhead inside a clip to trim it".into();
        return;
    };
    let t = app.quantize(app.t);
    let dur = app.scene.duration;
    // linked partners that span the playhead trim with it
    let mut who = vec![i];
    who.extend(cutout_core::link::partners(&app.scene, i).into_iter().filter(|&j| t > app.scene.layers[j].t_in && t < app.scene.layers[j].end(dur)));
    let root = app.assets.root.clone();
    if start {
        // the playhead stays on the frame it was on
        app.t = cutout_core::cut::trim_in(&mut app.scene, &root, &who, t, app.ripple);
    } else {
        cutout_core::cut::trim_out(&mut app.scene, &root, &who, t, app.ripple);
    }
    if app.playing.is_some() {
        app.toggle_play();
    }
    app.selected = Some(i);
    app.tl.clips = vec![i];
    app.edited();
    app.t = app.t.min(app.scene.duration - app.frame_dt()).max(0.0);
}

fn restore(app: &mut App, b: &Base) {
    app.scene.layers = b.layers.clone();
    app.scene.sounds = b.sounds.clone();
    app.scene.duration = b.duration;
}

/// Dragging near the timeline's sides scrolls it.
fn follow_pointer(app: &mut App, ui: &egui::Ui, x: f32, left: f32, right: f32) {
    let v = if x > right - 28.0 { x - (right - 28.0) } else if x < left + 28.0 && app.tl.scroll_t > 0.0 { x - (left + 28.0) } else { return };
    let dt = ui.input(|i| i.stable_dt).min(0.05);
    app.tl.scroll_t += v.clamp(-60.0, 60.0) * 12.0 * dt / app.tl.pps;
    ui.ctx().request_repaint();
}

/// 75.25 -> "1:15.25"
fn clock(t: f32) -> String {
    let cs = (t * 100.0).round() as i64;
    if cs >= 6000 { format!("{}:{:02}.{:02}", cs / 6000, cs / 100 % 60, cs % 100) } else { format!("{}.{:02} s", cs / 100, cs % 100) }
}

fn drop_marker(app: &mut App) {
    let t = (app.quantize(app.t) * 1000.0).round() / 1000.0;
    if app.scene.markers.iter().any(|m| (m - t).abs() < app.frame_dt() * 0.6) {
        return;
    }
    let i = app.scene.markers.partition_point(|m| *m < t);
    app.scene.markers.insert(i, t);
    app.status = format!("beat marker {} at {}", app.scene.markers.len(), clock(t));
    app.edited();
}

fn spread_clips(app: &mut App) {
    let mut who = app.tl.clips.clone();
    if who.is_empty() {
        who.extend(app.selected);
    }
    let root = app.assets.root.clone();
    let marks = app.scene.markers.clone();
    let (n, short) = cutout_core::cut::spread(&mut app.scene, &root, &who, &marks, app.ripple);
    if n == 0 {
        app.status = "no markers at or after the selected clips (B drops one at the playhead)".into();
        return;
    }
    app.status = format!("{n} clip{} on the markers", if n == 1 { "" } else { "s" });
    if n < who.len() {
        app.status += &format!("; {} more than there are markers, so the rest follow on", who.len() - n);
    }
    if short > 0 {
        app.status += &format!("; {short} too short to reach the next one");
    }
    app.edited();
}

fn delete_clips(app: &mut App) {
    let mut v = app.tl.clips.clone();
    if v.is_empty() {
        v.extend(app.selected);
    }
    // linked partners go too (a video and its detached audio)
    let v = cutout_core::link::with_partners(&app.scene, &v);
    app.tl.sel.clear();
    app.tl.curve = None;
    cutout_core::cut::remove(&mut app.scene, &v, app.ripple);
    app.selected = None;
    app.tl.clips.clear();
    app.edited();
}

/// Reorder tracks: `order` lists old track numbers from bottom to top.
fn apply_track_order(app: &mut App, order: &[u32]) {
    let mut map = vec![0u32; app.scene.track_count() as usize];
    for (new, &old) in order.iter().enumerate() {
        if (old as usize) < map.len() {
            map[old as usize] = new as u32;
        }
    }
    for i in 0..app.scene.layers.len() {
        let t = app.scene.track_of(i);
        app.scene.layers[i].track = Some(map[t as usize]);
    }
    app.tl.expanded = app.tl.expanded.iter().filter_map(|&t| map.get(t as usize).copied()).collect();
}

fn group_selected(app: &mut App) {
    app.scene.normalize_tracks();
    let mut tracks: Vec<u32> = app.tl.clips.iter().map(|&i| app.scene.track_of(i)).collect();
    tracks.sort();
    tracks.dedup();
    if tracks.is_empty() {
        return;
    }
    let mut n = 1;
    let name = loop {
        let c = format!("group {n}");
        if !app.scene.layers.iter().any(|l| l.group.as_deref() == Some(&c)) {
            break c;
        }
        n += 1;
    };
    // pull member tracks together just under the topmost one
    let top = *tracks.last().unwrap();
    let mut order: Vec<u32> = vec![];
    for t in 0..app.scene.track_count() {
        if tracks.contains(&t) {
            continue;
        }
        order.push(t);
    }
    let pos = order.iter().filter(|&&t| t < top).count();
    for (k, t) in tracks.iter().enumerate() {
        order.insert(pos + k, *t);
    }
    for i in 0..app.scene.layers.len() {
        if tracks.contains(&app.scene.track_of(i)) {
            app.scene.layers[i].group = Some(name.clone());
        }
    }
    apply_track_order(app, &order);
    app.status = format!("grouped {} tracks as “{name}” (right-click the folder to rename)", tracks.len());
    app.edited();
}

fn ungroup_selected(app: &mut App) {
    let Some(g) = app.selected.and_then(|i| app.scene.layers[i].group.clone()) else { return };
    for l in &mut app.scene.layers {
        if l.group.as_deref() == Some(&g) {
            l.group = None;
        }
    }
    app.tl.collapsed.remove(&g);
    app.edited();
}

/// Keys of a prop row (or of the camera) in time order, for ◀ ▶ navigation.
fn nav_times(app: &App, kind: &RowKind) -> Vec<f32> {
    let mut v: Vec<f32> = row_keys(app, kind).into_iter().map(|k| k.0).collect();
    v.sort_by(f32::total_cmp);
    v
}
fn jump(app: &mut App, kind: &RowKind, dir: i8) {
    let eps = app.frame_dt() * 0.5;
    let ts = nav_times(app, kind);
    let t = if dir < 0 { ts.iter().rev().find(|&&k| k < app.t - eps) } else { ts.iter().find(|&&k| k > app.t + eps) };
    if let Some(&t) = t {
        app.t = t;
        app.playing = None;
        if let Some(a) = &app.audio {
            a.stop();
        }
    }
}

/// Previous/next key of the selected clip (or anything) from the playhead.
pub fn jump_any(app: &mut App, dir: i8) {
    let eps = app.frame_dt() * 0.5;
    let mut ts: Vec<f32> = keys::all_keys(&app.scene).into_iter().filter(|(k, _)| app.selected.map_or(true, |s| k.layer == s)).map(|x| x.1).collect();
    ts.sort_by(f32::total_cmp);
    let t = if dir < 0 { ts.iter().rev().find(|&&k| k < app.t - eps) } else { ts.iter().find(|&&k| k > app.t + eps) };
    if let Some(&t) = t {
        app.t = t;
        app.playing = None;
    }
}

fn row_at(rows: &[Row], y: f32) -> Option<&Row> {
    rows.iter().find(|r| y >= r.y && y < r.y + r.h)
}

/// Track a dragged clip would land on at pointer y; (track, new track on top).
fn drop_target(app: &App, rows: &[Row], y: f32) -> Option<(u32, bool)> {
    let first = rows.iter().find(|r| matches!(r.kind, RowKind::Track(_) | RowKind::Group(_)))?;
    if y < first.y {
        return Some((app.scene.track_count(), true));
    }
    match &row_at(rows, y)?.kind {
        RowKind::Track(t) | RowKind::Prop(t, _) => Some((*t, false)),
        RowKind::Group(g) => group_tracks(app, g).last().map(|&t| (t, false)),
        _ => None,
    }
}

fn body(app: &mut App, ui: &mut egui::Ui, area: Rect, resp: &egui::Response) {
    let p = ui.painter_at(area);
    let left = area.min.x + HEAD_W;
    let track_w = (area.max.x - left).max(50.0);
    if app.tl.pps <= 0.0 {
        app.tl.pps = track_w / (app.scene.duration * 1.03).max(0.5);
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
            app.tl.scroll_y -= dy;
        }
    }
    app.tl.scroll_y = app.tl.scroll_y.clamp(0.0, (content_h - (area.max.y - rows_top) + 20.0).max(0.0));
    let span = track_w / app.tl.pps;
    let lo = -12.0 / app.tl.pps;
    let hi = (app.scene.duration - span * 0.5).max(lo);
    app.tl.scroll_t = app.tl.scroll_t.clamp(lo, hi);

    // ---------------- hit testing
    let hit_at = |app: &App, pos: Pos2| -> Hit {
        if pos.y < rows_top {
            let wy = area.min.y + RULER_H;
            if !app.words.is_empty() && pos.x >= left && pos.y >= wy && pos.y < wy + crate::audio::WORDS_H {
                for (i, w) in app.words.iter().enumerate() {
                    let (x0, x1) = (app.tl.x_of(left, w.s), app.tl.x_of(left, w.e));
                    if pos.x > x0 - 3.0 && pos.x < x1 + 3.0 {
                        let grab = ((x1 - x0) * 0.25).clamp(2.0, 5.0);
                        return Hit::Word(i, if pos.x < x0 + grab { Edge::In } else if pos.x > x1 - grab { Edge::Out } else { Edge::Body });
                    }
                }
            }
            let ay = area.min.y + RULER_H + if app.words.is_empty() { 0.0 } else { crate::audio::WORDS_H };
            if app.audio.is_some() && pos.x >= left && pos.y >= ay && pos.y < ay + crate::audio::AUDIO_H {
                if let Some(i) = crate::audio::sound_at(app, left, pos.x) {
                    return Hit::Sound(i);
                }
            }
            if pos.x >= left && pos.y < area.min.y + RULER_H && (pos.x - app.tl.x_of(left, app.scene.duration)).abs() < 7.0 && !crate::projects::in_cover(app) {
                return Hit::End;
            }
            // beat markers hang in the lower half of the ruler
            let near = |m: &f32| (app.tl.x_of(left, *m) - pos.x).abs();
            let hit = (0..app.scene.markers.len()).filter(|&i| near(&app.scene.markers[i]) <= 6.0).min_by(|&a, &b| near(&app.scene.markers[a]).total_cmp(&near(&app.scene.markers[b])));
            if let Some(i) = hit.filter(|_| pos.y > area.min.y + RULER_H * 0.45) {
                return Hit::Marker(i);
            }
            return if pos.x >= left { Hit::Ruler } else { Hit::Empty };
        }
        let Some(row) = row_at(&rows, pos.y) else { return Hit::Empty };
        let k = row.kind.clone();
        if pos.x < left {
            let x = pos.x - area.min.x - if row.indent { 14.0 } else { 0.0 };
            let xr = left - pos.x;
            return match &k {
                RowKind::Camera | RowKind::Group(_) | RowKind::Track(_) if x < 22.0 => Hit::Caret(k),
                RowKind::Group(_) | RowKind::Track(_) if xr < 26.0 => Hit::Lock(k),
                RowKind::Group(_) | RowKind::Track(_) if xr < 50.0 => Hit::Eye(k),
                RowKind::Prop(..) | RowKind::CameraProp(_) if (14.0..32.0).contains(&x) => Hit::KeyNav(k, -1),
                RowKind::Prop(..) | RowKind::CameraProp(_) if (32.0..50.0).contains(&x) => Hit::KeyNav(k, 0),
                RowKind::Prop(..) | RowKind::CameraProp(_) if (50.0..68.0).contains(&x) => Hit::KeyNav(k, 1),
                _ => Hit::Head(k),
            };
        }
        let ky = key_y(row);
        let mut best: Option<(f32, Vec<KeyRef>)> = None;
        for (t, ks, _) in row_keys(app, &k) {
            let d = (app.tl.x_of(left, t) - pos.x).abs();
            if d < 7.0 && (pos.y - ky).abs() < 7.0 && best.as_ref().map_or(true, |b| d < b.0) {
                best = Some((d, ks));
            }
        }
        if let Some((_, ks)) = best {
            return Hit::Keys(ks);
        }
        if let RowKind::Track(t) = k {
            // a generous edge, inside the clip and a bit outside it; where two
            // clips touch, the one under the pointer wins
            let mut near: Option<(f32, Hit)> = None;
            for i in clips_on(app, t) {
                let l = &app.scene.layers[i];
                let x0 = app.tl.x_of(left, l.t_in);
                let x1 = app.tl.x_of(left, l.end(app.scene.duration));
                let grab = ((x1 - x0) * 0.3).clamp(2.0, 10.0);
                if pos.x >= x0 && pos.x < x1 {
                    return if pos.x < x0 + grab { Hit::Clip(i, Edge::In) } else if pos.x > x1 - grab { Hit::Clip(i, Edge::Out) } else { Hit::Clip(i, Edge::Body) };
                }
                let (d, e) = if pos.x < x0 { (x0 - pos.x, Edge::In) } else { (pos.x - x1, Edge::Out) };
                if d < 8.0 && near.as_ref().is_none_or(|n| d < n.0) {
                    near = Some((d, Hit::Clip(i, e)));
                }
            }
            if let Some((_, h)) = near {
                return h;
            }
        }
        Hit::Empty
    };

    let (pressed, released, down, ptr, mods, dbl) =
        ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_released(), i.pointer.primary_down(), i.pointer.interact_pos(), i.modifiers, i.pointer.button_double_clicked(egui::PointerButton::Primary)));

    // hover cursor over clip edges
    if let Some(h) = ui.input(|i| i.pointer.hover_pos()).filter(|h| area.contains(*h) && app.tl.drag.is_none()) {
        match hit_at(app, h) {
            Hit::End | Hit::Clip(_, Edge::In) | Hit::Clip(_, Edge::Out) | Hit::Word(_, Edge::In) | Hit::Word(_, Edge::Out) => ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal),
            Hit::Keys(_) | Hit::Caret(_) | Hit::Eye(_) | Hit::Lock(_) | Hit::KeyNav(..) => ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand),
            Hit::Sound(_) | Hit::Marker(_) => ui.ctx().set_cursor_icon(egui::CursorIcon::Grab),
            _ => {}
        }
    }

    if pressed {
        if let Some(pos) = ptr.filter(|p| area.contains(*p) && resp.hovered()) {
            match hit_at(app, pos) {
                Hit::Ruler => app.tl.drag = Some(TlDrag::Scrub),
                Hit::End => app.tl.drag = Some(TlDrag::End { moved: false, start_x: pos.x }),
                Hit::Marker(i) => app.tl.drag = Some(TlDrag::Marker { i, moved: false, start_x: pos.x }),
                Hit::Sound(i) => {
                    app.tl.sound = Some(i);
                    app.tl.word = None;
                    app.selected = None;
                    app.tl.clips.clear();
                    app.tl.drag = Some(TlDrag::Sound { i, start_x: pos.x, orig: app.scene.sounds[i].t });
                }
                Hit::Word(i, edge) => {
                    app.tl.word = Some(i);
                    app.selected = None;
                    app.tl.clips.clear();
                    app.t = app.words[i].s;
                    app.playing = None;
                    if dbl {
                        crate::words_edit::open_transcript(app);
                    } else {
                        app.tl.drag = Some(TlDrag::Word { i, edge, start_x: pos.x, orig: (app.words[i].s, app.words[i].e) });
                    }
                }
                Hit::Keys(ks) => {
                    // clicking a key takes the playhead there, so the stage shows (and edits) that pose
                    if let Some(t) = keys::track(&app.scene, ks[0].layer, ks[0].prop).map(|tr| tr.time(ks[0].idx)) {
                        if !mods.shift {
                            app.t = t;
                            app.playing = None;
                            if let Some(a) = &app.audio {
                                a.stop();
                            }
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
                Hit::Clip(i, edge) => {
                    if mods.shift || mods.command {
                        if let Some(k) = app.tl.clips.iter().position(|&c| c == i) {
                            app.tl.clips.remove(k);
                            app.selected = app.tl.clips.last().copied();
                            return paint_all(app, &p, area, left, rows_top, &rows);
                        }
                        app.tl.clips.push(i);
                    } else if !app.tl.clips.contains(&i) {
                        app.tl.clips = vec![i];
                    }
                    app.selected = Some(i);
                    if dbl && matches!(app.scene.layers[i].kind, LayerKind::Comp(_)) {
                        // into the nested scene (the toolbar's back button returns)
                        app.open_comp(i);
                        return;
                    } else if dbl {
                        let t = app.scene.track_of(i);
                        if !app.tl.expanded.remove(&t) {
                            app.tl.expanded.insert(t);
                        }
                    } else {
                        let picked: Vec<usize> = if edge == Edge::Body { app.tl.clips.clone() } else { vec![i] };
                        let solo = picked.len() == 1;
                        // linked clips come along (⌥ drags just this one)
                        let movers = if mods.alt { picked } else { cutout_core::link::with_partners(&app.scene, &picked) };
                        let orig: Vec<(usize, Layer)> = movers.into_iter().filter(|&c| !app.scene.layers[c].locked).map(|c| (c, app.scene.layers[c].clone())).collect();
                        if !orig.is_empty() {
                            app.scene.normalize_tracks();
                            let base = Box::new(Base { layers: app.scene.layers.clone(), sounds: app.scene.sounds.clone(), duration: app.scene.duration });
                            let start_t = app.tl.t_of(left, pos.x);
                            app.tl.drag = Some(TlDrag::Clips { lead: i, start: pos, start_t, orig, base, edge, moved: false, solo });
                        }
                    }
                }
                Hit::Caret(RowKind::Camera) => app.tl.camera_expanded ^= true,
                Hit::Caret(RowKind::Track(t)) => {
                    if !app.tl.expanded.remove(&t) {
                        app.tl.expanded.insert(t);
                    }
                }
                Hit::Caret(RowKind::Group(g)) => {
                    if !app.tl.collapsed.remove(&g) {
                        app.tl.collapsed.insert(g);
                    }
                }
                Hit::Eye(k) | Hit::Lock(k) => {
                    let eye = matches!(hit_at(app, pos), Hit::Eye(_));
                    let members: Vec<usize> = match &k {
                        RowKind::Track(t) => clips_on(app, *t),
                        RowKind::Group(g) => group_tracks(app, g).into_iter().flat_map(|t| clips_on(app, t)).collect(),
                        _ => vec![],
                    };
                    let all = members.iter().all(|&i| if eye { app.scene.layers[i].hidden } else { app.scene.layers[i].locked });
                    for i in members {
                        if eye {
                            app.scene.layers[i].hidden = !all;
                        } else {
                            app.scene.layers[i].locked = !all;
                        }
                    }
                    app.edited();
                }
                Hit::KeyNav(k, d) => {
                    if d == 0 {
                        let (layer, prop) = match &k {
                            RowKind::Prop(t, p) => (clip_for(app, *t), *p),
                            RowKind::CameraProp(p) => (Some(CAMERA), *p),
                            _ => (None, PropId::Position),
                        };
                        if let Some(l) = layer {
                            toggle_key(app, l, prop);
                        }
                    } else {
                        jump(app, &k, d);
                    }
                }
                Hit::Head(RowKind::Track(t)) => {
                    if let Some(i) = clip_for(app, t) {
                        app.selected = Some(i);
                        app.tl.clips = vec![i];
                    }
                    if dbl {
                        if !app.tl.expanded.remove(&t) {
                            app.tl.expanded.insert(t);
                        }
                    } else {
                        app.tl.drag = Some(TlDrag::Track { from: t, start_y: pos.y, moved: false });
                    }
                }
                Hit::Head(RowKind::Group(g)) => {
                    let members: Vec<usize> = group_tracks(app, &g).into_iter().flat_map(|t| clips_on(app, t)).collect();
                    app.selected = members.first().copied();
                    app.tl.clips = members;
                    if dbl && !app.tl.collapsed.remove(&g) {
                        app.tl.collapsed.insert(g);
                    }
                }
                Hit::Head(RowKind::Prop(t, _)) => {
                    if let Some(i) = clip_for(app, t) {
                        app.selected = Some(i);
                    }
                }
                Hit::Head(_) | Hit::Caret(_) => {}
                Hit::Empty => {
                    if pos.x >= left {
                        app.tl.drag = Some(TlDrag::Marquee { start: pos, add: mods.shift });
                    }
                }
            }
        }
    }

    // ---------------- dragging
    app.tl.snap_line = None;
    app.tl.readout = None;
    app.tl.scrubbing = false;
    app.tl.drop_track = None;
    let snap_on = app.snap && !mods.command;
    if let (Some(pos), true) = (ptr, down) {
        let pps = app.tl.pps;
        match app.tl.drag.take() {
            Some(TlDrag::Word { i, edge, start_x, orig }) => {
                if i < app.words.len() {
                    let dt = (pos.x - start_x) / pps;
                    let (lo, hi) = crate::words_edit::bounds(&app.words, i);
                    let w = &mut app.words[i];
                    let (s0, e0) = (w.s, w.e);
                    match edge {
                        Edge::Body => {
                            let d = dt.clamp(lo - orig.0, hi - orig.1);
                            (w.s, w.e) = (orig.0 + d, orig.1 + d);
                        }
                        Edge::In => w.s = (orig.0 + dt).clamp(lo, w.e - 0.04),
                        Edge::Out => w.e = (orig.1 + dt).clamp(w.s + 0.04, hi),
                    }
                    if (w.s, w.e) != (s0, e0) {
                        crate::words_edit::touched(app);
                    }
                    app.tl.drag = Some(TlDrag::Word { i, edge, start_x, orig });
                }
            }
            Some(TlDrag::Sound { i, start_x, orig }) => {
                if i < app.scene.sounds.len() && (pos.x - start_x).abs() > 2.0 {
                    let (t, s) = snap(app, orig + (pos.x - start_x) / pps, &[], &[], app.scene.duration, pps, snap_on);
                    let t = (t * 1000.0).round() / 1000.0;
                    if t != app.scene.sounds[i].t {
                        app.scene.sounds[i].t = t.clamp(0.0, app.scene.duration);
                        app.tl.snap_line = s;
                        app.edited();
                    }
                }
                app.tl.drag = Some(TlDrag::Sound { i, start_x, orig });
            }
            Some(TlDrag::Marker { mut i, mut moved, start_x }) => {
                moved |= (pos.x - start_x).abs() > 2.0;
                if moved && i < app.scene.markers.len() {
                    // it doesn't snap to itself
                    let old = app.scene.markers.remove(i);
                    let (t, s) = snap(app, app.tl.t_of(left, pos.x), &[], &[], app.scene.duration, pps, snap_on);
                    let t = ((t * 1000.0).round() / 1000.0).max(0.0);
                    i = app.scene.markers.partition_point(|m| *m < t);
                    app.scene.markers.insert(i, t);
                    app.tl.snap_line = s;
                    app.tl.readout = Some((pos, format!("beat at {}", clock(t))));
                    if t != old {
                        app.edited();
                    }
                    follow_pointer(app, ui, pos.x, left, area.max.x);
                }
                app.tl.drag = Some(TlDrag::Marker { i, moved, start_x });
            }
            Some(TlDrag::End { mut moved, start_x }) => {
                moved |= (pos.x - start_x).abs() > 3.0;
                if moved {
                    let (t, s) = snap(app, app.tl.t_of(left, pos.x), &[], &[], 36000.0, pps, snap_on);
                    let t = t.max(app.frame_dt());
                    app.scene.fit_length = false;
                    app.scene.duration = (t * 1000.0).round() / 1000.0;
                    app.tl.snap_line = s;
                    app.tl.readout = Some((pos, format!("ends at {}", clock(t))));
                    app.status = "project length set by hand (the scene's \u{201c}As long as the clips\u{201d} switch undoes that)".into();
                    app.edited();
                    follow_pointer(app, ui, pos.x, left, area.max.x);
                }
                app.tl.drag = Some(TlDrag::End { moved, start_x });
            }
            Some(TlDrag::Scrub) => {
                let t = app.tl.t_of(left, pos.x);
                let (t, s) = snap(app, t, &[], &[], app.scene.duration, pps, snap_on && mods.shift);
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
                    let (na, s) = snap(app, anchor + (pos.x - start_x) / pps, &sel, &[], app.scene.duration, pps, snap_on);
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
                    let mut touched: Vec<(usize, PropId)> = sel.iter().map(|k| (k.layer, k.prop)).collect();
                    touched.sort_by_key(|x| (x.0, x.1));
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
                    // the playhead rides along with the key being dragged
                    app.t = na;
                    app.edited();
                }
                app.tl.drag = Some(TlDrag::Keys { start_x, anchor, orig, moved });
            }
            Some(TlDrag::Clips { lead, start, start_t, orig, base, edge, mut moved, solo }) => {
                moved |= (pos - start).length() > 3.0;
                if moved {
                    restore(app, &base);
                    let d_raw = app.tl.t_of(left, pos.x) - start_t;
                    let dur = app.scene.duration;
                    let fit = app.scene.fit_length;
                    let limit = if fit { 36000.0 } else { dur };
                    let fd = app.frame_dt();
                    let lead_o = app.scene.layers[lead].clone();
                    let mut movers: Vec<usize> = orig.iter().map(|o| o.0).collect();
                    // the lead first: trims follow it
                    movers.sort_by_key(|&m| m != lead);
                    let root = app.assets.root.clone();
                    match edge {
                        Edge::Body => {
                            let (nt, s) = snap(app, lead_o.t_in + d_raw, &[], &movers, limit, pps, snap_on);
                            let mut d = nt - lead_o.t_in;
                            // keep every moved clip inside [0, end]
                            for (_, o) in &orig {
                                d = d.max(-o.t_in);
                            }
                            app.tl.snap_line = s;
                            // vertical: move to another track when the lead clip fits there
                            let target = if solo { drop_target(app, &rows, pos.y) } else { None };
                            for (c, _) in &orig {
                                let mut l = app.scene.layers[*c].clone();
                                cutout_core::cut::shift_layer(&mut l, d);
                                if !fit {
                                    l.t_out = l.t_out.map(|x| x.min(dur));
                                }
                                app.scene.layers[*c] = l;
                            }
                            if let Some((t, new_top)) = target {
                                let l = &app.scene.layers[lead];
                                let (a, b) = (l.t_in, l.end(dur));
                                if new_top {
                                    app.tl.drop_track = Some((t, true));
                                } else if t != lead_o.track.unwrap_or(0) && !app.scene.track_busy(t, a, b, &movers) {
                                    app.scene.layers[lead].track = Some(t);
                                    app.scene.layers[lead].group = group_of(app, t).filter(|_| clips_on(app, t).iter().any(|&c| c != lead));
                                    app.tl.drop_track = Some((t, false));
                                }
                            }
                            app.tl.readout = Some((pos, format!("at {}", clock(app.scene.layers[lead].t_in))));
                        }
                        Edge::In => {
                            let (nt, s) = snap(app, lead_o.t_in + d_raw, &[], &movers, limit, pps, snap_on);
                            app.tl.snap_line = s;
                            let t = cutout_core::cut::trim_in(&mut app.scene, &root, &movers, nt, app.ripple);
                            app.peek = Some(t);
                        }
                        Edge::Out => {
                            let (nt, s) = snap(app, lead_o.end(dur) + d_raw, &[], &movers, limit, pps, snap_on);
                            app.tl.snap_line = s;
                            let t = cutout_core::cut::trim_out(&mut app.scene, &root, &movers, nt, app.ripple);
                            app.peek = Some((t - fd).max(0.0));
                        }
                    }
                    if edge != Edge::Body {
                        // the stage shows the frame being cut at
                        app.interacting = true;
                        let l = &app.scene.layers[lead];
                        let (now, was) = (l.end(app.scene.duration) - l.t_in, lead_o.end(dur) - lead_o.t_in);
                        app.tl.readout = Some((pos, format!("{} long  ({}{:.2} s)", clock(now), if now < was { "\u{2212}" } else { "+" }, (now - was).abs())));
                    }
                    app.edited();
                    follow_pointer(app, ui, pos.x, left, area.max.x);
                }
                app.tl.drag = Some(TlDrag::Clips { lead, start, start_t, orig, base, edge, moved, solo });
            }
            Some(TlDrag::Marquee { start, add }) => {
                let r = Rect::from_two_pos(start, pos);
                p.rect(r, 2.0, Color32::from_rgba_unmultiplied(232, 140, 64, 20), Stroke::new(1.0f32, ACCENT), egui::StrokeKind::Middle);
                app.tl.drag = Some(TlDrag::Marquee { start, add });
            }
            Some(TlDrag::Track { from, start_y, mut moved }) => {
                moved |= (pos.y - start_y).abs() > 4.0;
                if moved {
                    if let Some((t, top)) = drop_target(app, &rows, pos.y) {
                        app.tl.drop_track = Some((t, top));
                    }
                }
                app.tl.drag = Some(TlDrag::Track { from, start_y, moved });
            }
            None => {}
        }
    }
    if released || !down {
        match app.tl.drag.take() {
            Some(TlDrag::Clips { lead, base, moved: true, edge: Edge::Body, solo: true, .. }) => {
                if let Some((t, true)) = ptr.and_then(|p| drop_target(app, &rows, p.y)) {
                    app.scene.layers[lead].track = Some(t);
                    app.scene.layers[lead].group = None;
                } else if app.ripple {
                    // along the main track it slots in between the other clips
                    let (t, track) = (app.scene.layers[lead].t_in, app.scene.track_of(lead));
                    let moved = app.scene.layers[lead].clone();
                    let sounds = app.scene.sounds.clone();
                    restore(app, &base);
                    if app.scene.track_of(lead) == track && cutout_core::cut::ripples(&app.scene, lead) {
                        cutout_core::cut::reorder(&mut app.scene, lead, t);
                    } else {
                        // (not the main track: leave it, and its partners, where they were dropped)
                        let d = t - app.scene.layers[lead].t_in;
                        for j in cutout_core::link::partners(&app.scene, lead) {
                            cutout_core::cut::shift_layer(&mut app.scene.layers[j], d);
                        }
                        app.scene.layers[lead] = moved;
                        app.scene.sounds = sounds;
                    }
                }
                app.scene.normalize_tracks();
                app.edited();
            }
            Some(TlDrag::Track { from, moved: true, .. }) => {
                if let Some((to, top)) = ptr.and_then(|p| drop_target(app, &rows, p.y)) {
                    let to = if top { app.scene.track_count() - 1 } else { to };
                    if to != from {
                        let mut order: Vec<u32> = (0..app.scene.track_count()).filter(|&t| t != from).collect();
                        let pos = order.iter().position(|&t| t == to).map_or(order.len(), |k| if to > from { k + 1 } else { k });
                        order.insert(pos, from);
                        // a track dropped among a group's tracks joins it; dropped outside, it leaves
                        let g = group_of(app, to);
                        for i in clips_on(app, from) {
                            app.scene.layers[i].group = g.clone();
                        }
                        apply_track_order(app, &order);
                        app.edited();
                    }
                }
            }
            Some(TlDrag::Marquee { start, add }) => {
                if let Some(pos) = ptr {
                    let r = Rect::from_two_pos(start, pos);
                    if !add {
                        app.tl.sel.clear();
                    }
                    let (mut boxed, dur) = (vec![], app.scene.duration);
                    if r.width() > 3.0 || r.height() > 3.0 {
                        for row in &rows {
                            let ky = key_y(row);
                            if ky < r.min.y || ky > r.max.y {
                                continue;
                            }
                            if let RowKind::Track(t) = row.kind {
                                if app.tl.expanded.contains(&t) {
                                    continue;
                                }
                                // a clip wholly in the box is picked itself, not its keys
                                boxed.extend((0..app.scene.layers.len()).filter(|&i| {
                                    let l = &app.scene.layers[i];
                                    app.scene.track_of(i) == t && !l.locked && app.tl.x_of(left, l.t_in) >= r.min.x && app.tl.x_of(left, l.end(dur)) <= r.max.x
                                }));
                            }
                            for (t, ks, _) in row_keys(app, &row.kind) {
                                let ks: Vec<KeyRef> = ks.into_iter().filter(|k| !boxed.contains(&k.layer)).collect();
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
                        if !boxed.is_empty() {
                            if !add {
                                app.tl.clips.clear();
                            }
                            for i in boxed {
                                if !app.tl.clips.contains(&i) {
                                    app.tl.clips.push(i);
                                }
                            }
                            app.selected = app.tl.clips.first().copied();
                        }
                    } else {
                        app.tl.curve = None;
                        app.selected = None;
                        app.tl.clips.clear();
                    }
                }
            }
            _ => {}
        }
    }
    app.interacting |= app.tl.scrubbing;

    // context menu
    if resp.secondary_clicked() {
        app.tl.ctx_hit = ptr.map(|p| hit_at(app, p));
        match &app.tl.ctx_hit {
            Some(Hit::Keys(ks)) if !ks.iter().all(|k| app.tl.sel.contains(k)) => app.tl.sel = ks.clone(),
            Some(Hit::Clip(i, _)) => {
                if !app.tl.clips.contains(i) {
                    app.tl.clips = vec![*i];
                }
                app.selected = Some(*i);
            }
            Some(Hit::Head(RowKind::Group(g))) => app.tl.rename = Some((g.clone(), g.clone())),
            _ => {}
        }
    }
    resp.context_menu(|ui| context_menu(app, ui));

    // keyboard
    if !ui.ctx().wants_keyboard_input() {
        use egui::{Key, Modifiers};
        // ⌥⌘D before ⌘D (consume_key ignores extra ⌥)
        let (detach, link) = ui.input_mut(|i| (i.consume_key(Modifiers::COMMAND | Modifiers::ALT, Key::D), i.consume_key(Modifiers::COMMAND, Key::L)));
        if let (true, Some(i)) = (detach, app.selected) {
            let back = cutout_core::link::detached_audio_of(&app.scene, i).is_some() || cutout_core::link::video_of(&app.scene, i).is_some();
            crate::panels::layer_action(app, i, if back { "reattach" } else { "detach" });
        }
        if let (true, Some(i)) = (link, app.selected) {
            crate::panels::layer_action(app, i, "link");
        }
        let (del, copy, pastek, kall, esc, dup, split, grp, ungrp) = ui.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::Delete) || i.consume_key(Modifiers::NONE, Key::Backspace),
                i.consume_key(Modifiers::COMMAND, Key::C),
                i.consume_key(Modifiers::COMMAND, Key::V),
                i.consume_key(Modifiers::NONE, Key::K),
                i.key_pressed(Key::Escape),
                i.consume_key(Modifiers::COMMAND, Key::D),
                i.consume_key(Modifiers::NONE, Key::S) || i.consume_key(Modifiers::COMMAND, Key::B) || i.consume_key(Modifiers::COMMAND, Key::K),
                i.consume_key(Modifiers::COMMAND, Key::G),
                i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::G),
            )
        });
        if del {
            if !app.tl.sel.is_empty() {
                delete_selected(app);
            } else if app.selected.is_some() {
                delete_clips(app);
            }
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
        if let (true, Some(i)) = (dup, app.selected) {
            crate::panels::layer_action(app, i, "dup");
        }
        if let (true, Some(i)) = (split, clip_at_playhead(app)) {
            crate::panels::layer_action(app, i, "split");
        }
        // CapCut-style: Q trims the clip's start to the playhead, W its end
        let (q, w) = ui.input_mut(|i| (i.consume_key(Modifiers::NONE, Key::Q), i.consume_key(Modifiers::NONE, Key::W)));
        if q || w {
            trim_to_playhead(app, q);
        }
        // every clip on the selected clip's track (else the main one)
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::A)) {
            let s = &app.scene;
            if let Some(t) = app.selected.map(|i| s.track_of(i)).or_else(|| cutout_core::cut::main_track(s)) {
                app.tl.clips = (0..s.layers.len()).filter(|&i| s.track_of(i) == t && !s.layers[i].locked).collect();
                app.selected = app.tl.clips.first().copied();
                app.tl.sel.clear();
            }
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::B)) {
            drop_marker(app);
        }
        if ungrp {
            ungroup_selected(app);
        } else if grp && !app.tl.clips.is_empty() {
            group_selected(app);
        }
    }

    paint_all(app, &p, area, left, rows_top, &rows);
}

fn paint_all(app: &App, p: &egui::Painter, area: Rect, left: f32, rows_top: f32, rows: &[Row]) {
    // for files dragged in from Finder
    let tracks = rows.iter().filter_map(|r| if let RowKind::Track(t) = r.kind { Some((t, r.y, r.y + r.h)) } else { None }).collect();
    p.ctx().data_mut(|d| d.insert_temp(crate::import::rows_id(), crate::import::Rows { area: Some(area), left, scroll_t: app.tl.scroll_t, pps: app.tl.pps, tracks }));
    if let Some((pos, text)) = &app.tl.readout {
        let tp = p.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("tl_readout")));
        let g = tp.layout_no_wrap(text.clone(), egui::FontId::proportional(13.0), Color32::WHITE);
        let r = Rect::from_center_size(*pos + vec2(0.0, -30.0), g.size() + vec2(16.0, 10.0));
        let r = r.translate(vec2((area.min.x - r.min.x).max(0.0) + (area.max.x - r.max.x).min(0.0), 0.0));
        tp.rect_filled(r, 5.0, Color32::from_rgb(150, 84, 34));
        tp.galley(r.min + vec2(8.0, 5.0), g, Color32::WHITE);
    }
    paint(app, p, area, left, rows_top, rows);
    crate::audio::paint_rows(app, p, area, left, area.min.y + RULER_H);
    paint_ruler(app, p, area, left, rows_top);
}

fn context_menu(app: &mut App, ui: &mut egui::Ui) {
    match app.tl.ctx_hit.clone() {
        Some(Hit::Keys(_)) => {
            ui.label(egui::RichText::new(format!("{} keys", app.tl.sel.len())).color(T_SUBDUED));
            for e in Ease::NAMED {
                if ui.button(e.label()).clicked() {
                    set_ease_selected(app, e);
                    ui.close_menu();
                }
            }
            if ui.button(format!("{}  Edit curve…", ph::BEZIER_CURVE)).clicked() {
                app.tl.show_curve = true;
                app.tl.curve = app.tl.sel.first().copied();
                ui.close_menu();
            }
            ui.separator();
            if ui.button(format!("{}  Copy  ⌘C", ph::COPY)).clicked() {
                copy_selected(app);
                ui.close_menu();
            }
            if ui.button(format!("{}  Delete  ⌫", ph::TRASH)).clicked() {
                delete_selected(app);
                ui.close_menu();
            }
        }
        Some(Hit::Marker(i)) => {
            if ui.button(format!("{}  Delete marker", ph::TRASH)).clicked() {
                if i < app.scene.markers.len() {
                    app.scene.markers.remove(i);
                    app.edited();
                }
                ui.close_menu();
            }
            if ui.button("Delete all markers").clicked() {
                app.scene.markers.clear();
                app.edited();
                ui.close_menu();
            }
        }
        Some(Hit::Head(RowKind::Group(_))) => {
            if let Some((old, mut name)) = app.tl.rename.clone() {
                ui.label(egui::RichText::new("Group name").color(T_SUBDUED));
                let r = ui.text_edit_singleline(&mut name);
                r.request_focus();
                app.tl.rename = Some((old.clone(), name.clone()));
                if ui.input(|i| i.key_pressed(egui::Key::Enter)) || ui.button("Rename").clicked() {
                    let name = name.trim().to_string();
                    if !name.is_empty() && name != old {
                        for l in &mut app.scene.layers {
                            if l.group.as_deref() == Some(&old) {
                                l.group = Some(name.clone());
                            }
                        }
                        if app.tl.collapsed.remove(&old) {
                            app.tl.collapsed.insert(name);
                        }
                        app.edited();
                    }
                    app.tl.rename = None;
                    ui.close_menu();
                }
                if ui.button(format!("{}  Ungroup", ph::FOLDER_SIMPLE_MINUS)).clicked() {
                    for l in &mut app.scene.layers {
                        if l.group.as_deref() == Some(&old) {
                            l.group = None;
                        }
                    }
                    app.edited();
                    ui.close_menu();
                }
            }
        }
        _ => {}
    }
    // clip / track menu (separate so the match above stays readable)
    let clip = match app.tl.ctx_hit.clone() {
        Some(Hit::Clip(i, _)) => Some(i),
        Some(Hit::Head(RowKind::Track(t))) => clip_for(app, t),
        _ => None,
    };
    if let Some(i) = clip.filter(|&i| i < app.scene.layers.len()) {
        if ui.button(format!("{}  Split at playhead  S", ph::SCISSORS)).clicked() {
            crate::panels::layer_action(app, i, "split");
            ui.close_menu();
        }
        let has_link = app.scene.layers[i].link.is_some();
        if has_link && ui.button("Split only this clip").on_hover_text("Leave its linked partners whole").clicked() {
            crate::panels::layer_action(app, i, "split_one");
            ui.close_menu();
        }
        ui.separator();
        let l = &app.scene.layers[i];
        let is_video = matches!(l.kind, LayerKind::Baked(_));
        let is_audio = matches!(l.kind, LayerKind::Audio(_));
        let muted = if is_audio { l.hidden } else { l.audio.as_ref().is_none_or(|a| a.mute) };
        if cutout_core::link::detached_audio_of(&app.scene, i).is_some() || cutout_core::link::video_of(&app.scene, i).is_some() {
            if ui.button(format!("{}  Reattach audio  ⌥⌘D", ph::ARROWS_MERGE)).clicked() {
                crate::panels::layer_action(app, i, "reattach");
                ui.close_menu();
            }
        } else if is_video && ui.add_enabled(cutout_core::link::can_detach(&app.scene, &app.assets.root, i).is_ok(), egui::Button::new(format!("{}  Detach audio  ⌥⌘D", ph::ARROWS_SPLIT))).clicked() {
            crate::panels::layer_action(app, i, "detach");
            ui.close_menu();
        }
        if is_video || is_audio {
            let label = if muted { format!("{}  Unmute clip audio", ph::SPEAKER_HIGH) } else { format!("{}  Mute clip audio", ph::SPEAKER_SLASH) };
            if ui.button(label).clicked() {
                crate::panels::layer_action(app, i, "mute");
                ui.close_menu();
            }
        }
        let many = app.tl.clips.len() >= 2 && app.tl.clips.contains(&i);
        if has_link || many {
            let label = if has_link { format!("{}  Unlink  ⌘L", ph::LINK_BREAK) } else { format!("{}  Link clips  ⌘L", ph::LINK) };
            if ui.button(label).clicked() {
                crate::panels::layer_action(app, i, "link");
                ui.close_menu();
            }
        }
        ui.separator();
        if ui.button("Start clip at playhead").clicked() {
            let t = app.quantize(app.t);
            let d = t - app.scene.layers[i].t_in;
            let l = &mut app.scene.layers[i];
            cutout_core::cut::shift_layer(l, d);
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
        if ui.button(format!("{}  Key pose at playhead  K", ph::DIAMOND)).clicked() {
            app.selected = Some(i);
            key_all(app);
            ui.close_menu();
        }
        ui.separator();
        if ui.button(format!("{}  Group  ⌘G", ph::FOLDER_SIMPLE_PLUS)).clicked() {
            group_selected(app);
            ui.close_menu();
        }
        if ui.button(format!("{}  Duplicate  ⌘D", ph::COPY)).clicked() {
            crate::panels::layer_action(app, i, "dup");
            ui.close_menu();
        }
        if ui.button(format!("{}  Delete  ⌫", ph::TRASH)).clicked() {
            delete_clips(app);
            ui.close_menu();
        }
    } else if !matches!(app.tl.ctx_hit, Some(Hit::Keys(_)) | Some(Hit::Head(RowKind::Group(_)))) {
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

fn caret(p: &egui::Painter, c: Pos2, open: bool) {
    p.text(c, egui::Align2::CENTER_CENTER, if open { ph::CARET_DOWN } else { ph::CARET_RIGHT }, egui::FontId::proportional(12.0), T_SUBDUED);
}

fn paint(app: &App, p: &egui::Painter, area: Rect, left: f32, rows_top: f32, rows: &[Row]) {
    let tl = &app.tl;
    p.rect_filled(area, 0.0, Color32::from_rgb(20, 24, 25));
    let dur = app.scene.duration;
    let x_end = tl.x_of(left, dur);
    if x_end < area.max.x {
        p.rect_filled(Rect::from_min_max(pos2(x_end.max(left), rows_top), area.max), 0.0, Color32::from_rgb(15, 18, 19));
    }
    let small = egui::FontId::proportional(11.0);
    let label_f = egui::FontId::proportional(12.0);
    let icon_f = egui::FontId::proportional(13.0);
    let mono = egui::FontId::monospace(10.5);
    let rows_clip = Rect::from_min_max(pos2(area.min.x, rows_top), area.max);
    let pr = p.with_clip_rect(rows_clip);
    let lane = pr.with_clip_rect(Rect::from_min_max(pos2(left, rows_top), area.max));
    let head_bg = Color32::from_rgb(26, 30, 32);
    let line = Color32::from_rgb(33, 38, 40);

    // faint second grid
    let steps = grid_steps(app);
    let mut t = (tl.t_of(left, left).max(0.0) / steps.0).floor() * steps.0;
    while t <= dur && tl.x_of(left, t) < area.max.x {
        let x = tl.x_of(left, t);
        lane.line_segment([pos2(x, rows_top), pos2(x, area.max.y)], Stroke::new(1.0f32, Color32::from_white_alpha(6)));
        t += steps.0;
    }

    for row in rows {
        if row.y + row.h < rows_top || row.y > area.max.y {
            continue;
        }
        let cy = row.y + row.h / 2.0;
        let ind = if row.indent { 14.0 } else { 0.0 };
        let lx = area.min.x + ind;
        let head = Rect::from_min_max(pos2(area.min.x, row.y), pos2(left, row.y + row.h));
        let is_sel_track = match &row.kind {
            RowKind::Track(t) | RowKind::Prop(t, _) => app.selected.map_or(false, |s| s < app.scene.layers.len() && app.scene.track_of(s) == *t),
            _ => false,
        };
        let hb = match row.kind {
            RowKind::Prop(..) | RowKind::CameraProp(_) => Color32::from_rgb(22, 26, 28),
            RowKind::Group(_) => Color32::from_rgb(32, 37, 39),
            _ if is_sel_track => Color32::from_rgb(40, 38, 36),
            _ => head_bg,
        };
        pr.rect_filled(head, 0.0, hb);
        if row.indent {
            pr.rect_filled(Rect::from_min_size(pos2(area.min.x + 6.0, row.y), vec2(2.0, row.h)), 0.0, Color32::from_rgb(60, 66, 70));
        }
        pr.line_segment([pos2(area.min.x, row.y + row.h), pos2(area.max.x, row.y + row.h)], Stroke::new(1.0f32, line));
        let eye_x = left - 38.0;
        let lock_x = left - 14.0;
        let toggles = |hidden: bool, locked: bool| {
            pr.text(pos2(eye_x, cy), egui::Align2::CENTER_CENTER, if hidden { ph::EYE_SLASH } else { ph::EYE }, icon_f.clone(), if hidden { ACCENT } else { Color32::from_rgb(90, 100, 105) });
            pr.text(pos2(lock_x, cy), egui::Align2::CENTER_CENTER, if locked { ph::LOCK_SIMPLE } else { ph::LOCK_SIMPLE_OPEN }, icon_f.clone(), if locked { ACCENT } else { Color32::from_rgb(70, 78, 82) });
        };
        match &row.kind {
            RowKind::Camera => {
                caret(&pr, pos2(lx + 11.0, cy), tl.camera_expanded);
                pr.text(pos2(lx + 26.0, cy), egui::Align2::LEFT_CENTER, ph::VIDEO_CAMERA, icon_f.clone(), Color32::from_rgb(140, 180, 130));
                pr.text(pos2(lx + 44.0, cy), egui::Align2::LEFT_CENTER, "Camera", label_f.clone(), T_DEFAULT);
                let x0 = tl.x_of(left, 0.0).max(left);
                lane.rect_filled(Rect::from_min_max(pos2(x0, row.y + 4.0), pos2(x_end.min(area.max.x), row.y + row.h - 4.0)), 4.0, CAMERA_COL.gamma_multiply(0.55));
            }
            RowKind::Group(g) => {
                let open = !tl.collapsed.contains(g);
                caret(&pr, pos2(lx + 11.0, cy), open);
                pr.text(pos2(lx + 26.0, cy), egui::Align2::LEFT_CENTER, if open { ph::FOLDER_SIMPLE_DASHED } else { ph::FOLDER_SIMPLE }, icon_f.clone(), Color32::from_rgb(200, 170, 110));
                pr.text(pos2(lx + 44.0, cy), egui::Align2::LEFT_CENTER, g, label_f.clone(), T_DEFAULT);
                let members: Vec<usize> = group_tracks(app, g).into_iter().flat_map(|t| clips_on(app, t)).collect();
                toggles(members.iter().all(|&i| app.scene.layers[i].hidden), members.iter().all(|&i| app.scene.layers[i].locked));
                // summary bar over the group's span
                if let (Some(a), Some(b)) = (
                    members.iter().map(|&i| app.scene.layers[i].t_in).reduce(f32::min),
                    members.iter().map(|&i| app.scene.layers[i].end(dur)).reduce(f32::max),
                ) {
                    // a folded-up preview of the folder: every clip, one thin lane per track
                    let r = Rect::from_min_max(pos2(tl.x_of(left, a), row.y + 4.0), pos2(tl.x_of(left, b), row.y + row.h - 4.0));
                    lane.rect_filled(r, 3.0, Color32::from_rgb(34, 38, 40));
                    let tracks = group_tracks(app, g);
                    let n = tracks.len().max(1) as f32;
                    let band = ((r.height() - 4.0) / n).max(1.0);
                    for (k, t) in tracks.iter().rev().enumerate() {
                        let y0 = (r.min.y + 2.0 + k as f32 * band).min(r.max.y - 3.0);
                        let y1 = (y0 + (band - if band > 3.0 { 1.0 } else { 0.0 })).min(r.max.y - 2.0);
                        for i in clips_on(app, *t) {
                            let l = &app.scene.layers[i];
                            let (cx0, cx1) = (tl.x_of(left, l.t_in), tl.x_of(left, l.end(dur)));
                            if cx1 < left || cx0 > area.max.x {
                                continue;
                            }
                            let c = type_color(l).gamma_multiply(if l.hidden { 0.25 } else { 0.85 });
                            lane.rect_filled(Rect::from_min_max(pos2(cx0 + 0.5, y0), pos2((cx1 - 0.5).max(cx0 + 1.0), y1)), 1.0, c);
                        }
                    }
                    let label = format!("{} clips", members.len());
                    let lp = pos2(r.min.x.max(left) + 6.0, cy);
                    let g_ = lane.layout_no_wrap(label, small.clone(), Color32::from_white_alpha(220));
                    lane.rect_filled(Rect::from_min_size(lp - vec2(4.0, g_.size().y / 2.0 + 1.0), g_.size() + vec2(8.0, 2.0)), 3.0, Color32::from_black_alpha(150));
                    lane.galley(lp - vec2(0.0, g_.size().y / 2.0), g_, Color32::WHITE);
                }
            }
            RowKind::Track(t) => {
                let open = tl.expanded.contains(t);
                caret(&pr, pos2(lx + 11.0, cy), open);
                let c = clips_on(app, *t);
                pr.text(pos2(lx + 24.0, cy), egui::Align2::LEFT_CENTER, format!("V{}", t + 1), egui::FontId::monospace(11.0), if is_sel_track { Color32::WHITE } else { T_SUBDUED });
                toggles(c.iter().all(|&i| app.scene.layers[i].hidden), c.iter().all(|&i| app.scene.layers[i].locked));
                for i in c {
                    paint_clip(app, &lane, i, row, left, area);
                }
            }
            RowKind::Prop(_, prop) | RowKind::CameraProp(prop) => {
                let layer = match &row.kind {
                    RowKind::Prop(t2, _) => clip_for(app, *t2),
                    _ => Some(CAMERA),
                };
                let tr = layer.and_then(|l| keys::track(&app.scene, l, *prop));
                let animated = tr.map_or(false, |tr| tr.len() > 1);
                let at_key = tr.map_or(false, |tr| animated && (0..tr.len()).any(|k| (tr.time(k) - app.t).abs() < 0.5 / app.scene.fps));
                let nav = if animated { T_DEFAULT } else { Color32::from_rgb(70, 78, 82) };
                pr.text(pos2(lx + 23.0, cy), egui::Align2::CENTER_CENTER, ph::CARET_LEFT, small.clone(), nav);
                let kc = if animated { ACCENT } else { Color32::from_rgb(110, 118, 122) };
                key_shape(&pr, pos2(lx + 41.0, cy), 4.5, Ease::Linear, if at_key { kc } else { hb }, Stroke::new(1.2f32, kc));
                pr.text(pos2(lx + 59.0, cy), egui::Align2::CENTER_CENTER, ph::CARET_RIGHT, small.clone(), nav);
                pr.text(pos2(lx + 74.0, cy), egui::Align2::LEFT_CENTER, layer.map_or(prop.label().to_string(), |l| keys::prop_label(&app.scene, l, *prop)), small.clone(), T_SUBDUED);
                if let Some(tr) = tr {
                    pr.text(pos2(left - 8.0, cy), egui::Align2::RIGHT_CENTER, tr.value_text(app.t), mono.clone(), T_DEFAULT);
                }
            }
        }
        // keys
        let rk = match row.kind {
            RowKind::Track(_) | RowKind::Camera => 3.8,
            _ => 5.0,
        };
        let ky = key_y(row);
        let kl = pr.with_clip_rect(Rect::from_min_max(pos2(left - 6.0, rows_top), area.max));
        let mut ks_all = row_keys(app, &row.kind);
        ks_all.sort_by(|a, b| a.0.total_cmp(&b.0));
        if matches!(row.kind, RowKind::Prop(..) | RowKind::CameraProp(_)) && ks_all.len() > 1 {
            let xa = tl.x_of(left, ks_all[0].0).max(left);
            let xb = tl.x_of(left, ks_all[ks_all.len() - 1].0).min(area.max.x);
            if xb > xa {
                kl.line_segment([pos2(xa, ky), pos2(xb, ky)], Stroke::new(1.0f32, Color32::from_rgb(70, 62, 52)));
            }
        }
        for (t, ks, ease) in ks_all {
            let x = tl.x_of(left, t);
            if x < left - 6.0 || x > area.max.x + 6.0 {
                continue;
            }
            let sel = ks.iter().any(|k| tl.sel.contains(k));
            let fill = if sel { ACCENT } else if matches!(row.kind, RowKind::Prop(..) | RowKind::CameraProp(_)) { Color32::from_rgb(220, 226, 228) } else { Color32::from_rgb(235, 235, 235) };
            let stroke = Stroke::new(1.0f32, if sel { Color32::WHITE } else { Color32::from_rgb(20, 24, 25) });
            key_shape(&kl, pos2(x, ky), rk, ease, fill, stroke);
        }
    }
    // drop indicator for a dragged clip or track
    if let Some((t, top)) = tl.drop_track {
        let y = if top {
            rows.iter().find(|r| matches!(r.kind, RowKind::Track(_) | RowKind::Group(_))).map(|r| r.y)
        } else {
            rows.iter().find(|r| r.kind == RowKind::Track(t)).map(|r| r.y)
        };
        if let Some(y) = y {
            if top {
                pr.line_segment([pos2(area.min.x, y), pos2(area.max.x, y)], Stroke::new(2.0f32, ACCENT));
            } else {
                pr.rect_stroke(Rect::from_min_max(pos2(area.min.x + 1.0, y + 1.0), pos2(area.max.x - 1.0, y + TRACK_H - 1.0)), 3.0, Stroke::new(1.5f32, ACCENT), egui::StrokeKind::Inside);
            }
        }
    }
    p.line_segment([pos2(left, rows_top), pos2(left, area.max.y)], Stroke::new(1.0f32, Color32::from_rgb(38, 43, 46)));
}

fn paint_clip(app: &App, lane: &egui::Painter, i: usize, row: &Row, left: f32, area: Rect) {
    let tl = &app.tl;
    let l = &app.scene.layers[i];
    let dur = app.scene.duration;
    let x0 = tl.x_of(left, l.t_in);
    let x1 = tl.x_of(left, l.end(dur));
    if x1 < left || x0 > area.max.x {
        return;
    }
    let sel = app.tl.clips.contains(&i);
    let primary = app.selected == Some(i);
    let w = x1 - x0;
    let base = type_color(l);
    let body = if l.hidden { base.gamma_multiply(0.3) } else if sel { base } else { base.gamma_multiply(0.72) };
    // short clips (one caption word, a flash) draw as flat pills: no strip,
    // handles or icon, just the color and whatever text fits
    let compact = w < 46.0;
    let r = Rect::from_min_max(pos2(x0 + if compact { 0.5 } else { 1.0 }, row.y + 3.0), pos2(x1 - if compact { 0.5 } else { 1.0 }, row.y + row.h - 3.0));
    let round = if compact { 2.0 } else { 4.0 };
    lane.rect_filled(r, round, body);
    if !compact {
        let strip = Rect::from_min_max(r.min, pos2(r.max.x, r.min.y + 14.0));
        lane.rect_filled(strip, egui::CornerRadius { nw: 4, ne: 4, sw: 0, se: 0 }, Color32::from_white_alpha(if sel { 26 } else { 12 }));
    }
    if sel {
        lane.rect_stroke(r, round, Stroke::new(if primary { 1.5f32 } else { 1.0f32 }, Color32::WHITE), egui::StrokeKind::Inside);
        if !compact {
            let hc = Color32::from_white_alpha(120);
            lane.rect_filled(Rect::from_min_max(pos2(r.min.x + 2.0, r.min.y + 4.0), pos2(r.min.x + 4.0, r.max.y - 4.0)), 1.0, hc);
            lane.rect_filled(Rect::from_min_max(pos2(r.max.x - 4.0, r.min.y + 4.0), pos2(r.max.x - 2.0, r.max.y - 4.0)), 1.0, hc);
        }
    }
    if let LayerKind::Captions(c) = &l.kind {
        crate::captions_ui::paint_groups(app, lane, c, r, left, compact);
    }
    if matches!(l.kind, LayerKind::Audio(_)) || (matches!(l.kind, LayerKind::Baked(_)) && l.audio.as_ref().is_some_and(|a| !a.mute)) {
        crate::audio::paint_clip_wave(app, lane, l, r, left, if l.hidden { Color32::from_white_alpha(50) } else { Color32::from_rgb(150, 220, 205) });
    }
    // text clips say what they say; other clips show their name
    let said = match &l.kind {
        LayerKind::Text(tx) => {
            let t = if tx.lines.is_empty() { tx.text.clone() } else { tx.lines.iter().map(|ln| ln.text.as_str()).collect::<Vec<_>>().join(" ") };
            Some(t.replace('\n', " ").trim().to_string()).filter(|t| !t.is_empty())
        }
        _ => None,
    };
    let col = if l.hidden { Color32::from_white_alpha(90) } else { Color32::from_white_alpha(235) };
    let pad = if compact { 3.0 } else { 8.0 };
    let tc = lane.with_clip_rect(r.shrink2(vec2(pad - 1.0, 0.0)).intersect(lane.clip_rect()));
    let tx = r.min.x.max(left) + pad;
    let font = egui::FontId::proportional(11.0);
    if compact {
        if let Some(t) = said.filter(|_| w > 14.0) {
            tc.text(pos2(tx, r.center().y), egui::Align2::LEFT_CENTER, t, font, col);
        }
        return;
    }
    let mut lock = if l.locked { format!("  {}", ph::LOCK_SIMPLE) } else { String::new() };
    if l.link.is_some() {
        lock += &format!("  {}", ph::LINK_SIMPLE);
    }
    if l.audio.as_ref().is_some_and(|a| a.mute) || (matches!(l.kind, LayerKind::Audio(_)) && l.hidden) {
        lock += &format!("  {}", ph::SPEAKER_SLASH);
    }
    let label = match &said {
        Some(t) => format!("{}  {t}{lock}", type_icon(l)),
        None => format!("{}  {}{lock}", type_icon(l), l.id),
    };
    // a cut take: where one piece of the source ends and the next begins
    for ct in cutout_core::media::cut_times(l) {
        let x = tl.x_of(left, ct);
        if x > r.min.x + 2.0 && x < r.max.x - 2.0 {
            lane.line_segment([pos2(x, r.min.y + 15.0), pos2(x, r.max.y - 1.0)], Stroke::new(1.0f32, Color32::from_black_alpha(150)));
            lane.line_segment([pos2(x + 1.0, r.min.y + 15.0), pos2(x + 1.0, r.max.y - 1.0)], Stroke::new(1.0f32, Color32::from_white_alpha(40)));
        }
    }
    tc.text(pos2(tx, r.min.y + 7.5), egui::Align2::LEFT_CENTER, label, font, col);
    if said.is_some() && w > 120.0 {
        // the id stays findable, quietly, under the text
        tc.text(pos2(tx, r.max.y - 6.0), egui::Align2::LEFT_CENTER, &l.id, egui::FontId::proportional(9.5), Color32::from_white_alpha(110));
    }
}

fn grid_steps(app: &App) -> (f32, f32) {
    let fps = app.scene.fps;
    let steps = [1.0 / fps, 2.0 / fps, 5.0 / fps, 10.0 / fps, 0.5, 1.0, 2.0, 5.0, 10.0, 30.0, 60.0];
    let major = steps.iter().copied().find(|s| s * app.tl.pps >= 70.0).unwrap_or(60.0);
    let minor = steps.iter().copied().rev().find(|s| *s < major && s * app.tl.pps >= 9.0).unwrap_or(major);
    (major, minor)
}

fn paint_ruler(app: &App, p: &egui::Painter, area: Rect, left: f32, rows_top: f32) {
    let tl = &app.tl;
    let ruler = Rect::from_min_max(area.min, pos2(area.max.x, area.min.y + RULER_H));
    p.rect_filled(ruler, 0.0, Color32::from_rgb(28, 33, 35));
    p.line_segment([pos2(area.min.x, ruler.max.y), pos2(area.max.x, ruler.max.y)], Stroke::new(1.0f32, Color32::from_rgb(38, 43, 46)));
    let fps = app.scene.fps;
    let dur = app.scene.duration;
    let f = (app.t * fps).round() as i64;
    let secs = app.t;
    let tc = format!("{:02}:{:02}:{:02}", (secs / 60.0) as i32, secs as i32 % 60, ((secs.fract()) * fps).round() as i32 % fps.max(1.0) as i32);
    p.text(pos2(area.min.x + 10.0, ruler.center().y), egui::Align2::LEFT_CENTER, tc, egui::FontId::monospace(13.0), ACCENT);
    p.text(pos2(left - 10.0, ruler.center().y), egui::Align2::RIGHT_CENTER, format!("f {f}"), egui::FontId::monospace(10.5), T_SUBDUED);
    let (major, minor) = grid_steps(app);
    let small = egui::FontId::proportional(10.5);
    let t0 = tl.t_of(left, left).max(0.0);
    let t1 = tl.t_of(left, area.max.x).min(dur);
    let rp = p.with_clip_rect(Rect::from_min_max(pos2(left, area.min.y), area.max));
    let mut t = (t0 / minor).floor() * minor;
    while t <= t1 + 1e-6 {
        let x = tl.x_of(left, t);
        let is_major = ((t / major).round() * major - t).abs() < 1e-4;
        let h = if is_major { 9.0 } else { 4.0 };
        rp.line_segment([pos2(x, ruler.max.y - h), pos2(x, ruler.max.y)], Stroke::new(1.0f32, if is_major { T_SUBDUED } else { Color32::from_rgb(70, 78, 82) }));
        if is_major {
            let tr = (t * 1000.0).round() / 1000.0;
            let label = if major < 0.5 { format!("{}f", (t * fps).round() as i64) } else if (tr - tr.round()).abs() < 1e-3 { format!("{:.0}s", tr.round()) } else { format!("{tr:.1}s") };
            rp.text(pos2(x + 3.0, ruler.min.y + 3.0), egui::Align2::LEFT_TOP, label, small.clone(), T_SUBDUED);
        }
        t += minor;
    }
    // the project's end: drag it to set the length
    let ex = tl.x_of(left, dur);
    if ex >= left {
        let c = if matches!(tl.drag, Some(TlDrag::End { .. })) { ACCENT } else { T_SUBDUED };
        rp.line_segment([pos2(ex, area.min.y), pos2(ex, area.max.y)], Stroke::new(1.0f32, c.gamma_multiply(0.6)));
        rp.rect_filled(Rect::from_min_max(pos2(ex - 2.0, ruler.min.y + 3.0), pos2(ex + 2.0, ruler.max.y - 3.0)), 2.0, c);
    }
    // beat markers
    let c = Color32::from_rgb(120, 220, 170);
    for (i, &m) in app.scene.markers.iter().enumerate() {
        let x = tl.x_of(left, m);
        if x < left || x > area.max.x {
            continue;
        }
        let held = matches!(tl.drag, Some(TlDrag::Marker { i: k, .. }) if k == i);
        rp.line_segment([pos2(x, ruler.max.y), pos2(x, area.max.y)], Stroke::new(1.0f32, c.gamma_multiply(if held { 0.8 } else { 0.28 })));
        let y = ruler.max.y - 5.0;
        rp.add(egui::Shape::convex_polygon(vec![pos2(x, y - 5.0), pos2(x + 4.5, y), pos2(x, y + 5.0), pos2(x - 4.5, y)], if held { Color32::WHITE } else { c }, Stroke::NONE));
    }
    if let Some(s) = tl.snap_line {
        let x = tl.x_of(left, s);
        rp.line_segment([pos2(x, area.min.y), pos2(x, area.max.y)], Stroke::new(1.0f32, Color32::from_rgb(255, 70, 200)));
    }
    let x = tl.x_of(left, app.t);
    if x >= left {
        rp.line_segment([pos2(x, area.min.y), pos2(x, area.max.y)], Stroke::new(1.5f32, ACCENT));
        rp.add(egui::Shape::convex_polygon(
            vec![pos2(x - 6.0, area.min.y), pos2(x + 6.0, area.min.y), pos2(x + 6.0, area.min.y + 10.0), pos2(x, area.min.y + 16.0), pos2(x - 6.0, area.min.y + 10.0)],
            ACCENT,
            Stroke::NONE,
        ));
    }
    let _ = rows_top;
}

/// Every time a key or edge may snap to, except the keys being dragged.
fn snap_targets(app: &App, exclude: &[KeyRef], skip: &[usize]) -> Vec<f32> {
    let mut v = vec![0.0, app.scene.duration, app.t];
    for (k, t) in keys::all_keys(&app.scene) {
        if !exclude.contains(&k) && !skip.contains(&k.layer) {
            v.push(t);
        }
    }
    for (i, l) in app.scene.layers.iter().enumerate() {
        if skip.contains(&i) {
            continue;
        }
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
    v.extend(app.scene.markers.iter().copied());
    v
}

/// Snap t to a target within SNAP_PX, else to the frame grid. Returns (t, snapped target).
/// `skip`: clips being moved (their own edges don't count); `limit`: the latest time allowed.
fn snap(app: &App, t: f32, exclude: &[KeyRef], skip: &[usize], limit: f32, pps: f32, enabled: bool) -> (f32, Option<f32>) {
    if enabled {
        let th = SNAP_PX / pps;
        let mut best: Option<f32> = None;
        for c in snap_targets(app, exclude, skip) {
            if (c - t).abs() < th && best.map_or(true, |b| (c - t).abs() < (b - t).abs()) {
                best = Some(c);
            }
        }
        if let Some(b) = best {
            return (b.clamp(0.0, limit), Some(b));
        }
    }
    (((t * app.scene.fps).round() / app.scene.fps).clamp(0.0, limit), None)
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
    let tr_no = app.scene.track_of(i);
    app.tl.expanded.insert(tr_no);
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
        let t = app.scene.track_of(layer);
        app.tl.expanded.insert(t);
    }
    app.edited();
}

fn insert_current(app: &mut App, layer: usize, prop: PropId, t: f32, eps: f32) {
    use cutout_core::anim::Track;
    fn add<T: cutout_core::anim::Lerp + PartialEq>(tr: &mut Track<T>, t: f32, eps: f32) {
        let v = tr.eval_keys(t); // the keys alone: an expression keeps working on top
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
            PropId::MusicGain => {
                if let Some(m) = &mut app.scene.music {
                    add(&mut m.gain_db, t, eps)
                }
            }
            PropId::Effect(..) => keys::key_effect_here(&mut app.scene.post, prop, t, eps),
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
        PropId::Yaw => add(&mut tr.yaw, t, eps),
        PropId::Pitch => add(&mut tr.pitch, t, eps),
        PropId::Mark(n) => {
            if let LayerKind::Image(im) = &mut l.kind {
                if let Some(m) = im.marks.get_mut(n) {
                    add(&mut m.progress, t, eps)
                }
            } else if let Some(tr) = keys::text_fx_track(l, prop) {
                add(tr, t, eps)
            }
        }
        PropId::Value => {
            if let LayerKind::Text(tx) = &mut l.kind {
                if let Some(v) = &mut tx.value {
                    add(v, t, eps)
                }
            }
        }
        PropId::Reveal | PropId::Tail => {
            if let Some(tr) = keys::text_fx_track(l, prop) {
                add(tr, t, eps)
            }
        }
        _ => keys::key_extra_here(l, prop, t, eps),
    }
}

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
        ui.label(format!("{who} · {} · {:.2}s → {:.2}s ({:.0} frames)", keys::prop_label(&app.scene, k.layer, k.prop), t0, t1, (t1 - t0) * app.scene.fps));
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

