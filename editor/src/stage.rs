//! The stage: shows the GPU frame, picks layers, and drags/scales/rotates them
//! with snapping to the centre lines and Instagram's safe zones.

use crate::{App, ACCENT};
use cutout_core::anim::{Ease, Vec2};
use cutout_core::plan::{self, Affine};
use eframe::egui::{self, pos2, vec2, Color32, Pos2, Rect, Sense, Stroke};

#[derive(Default)]
pub struct StageState {
    /// Extra zoom on top of fit-to-panel, and pan in screen points.
    pub zoom: f32,
    pub pan: egui::Vec2,
    drag: Option<Drag>,
    guides: Vec<Guide>,
    pub hover: Option<usize>,
    /// Mark tool (M): dragging on a selected image adds a highlight box.
    pub mark_tool: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Move,
    Scale,
    /// Side handle: stretch one axis (0 = x, 1 = y) via transform.scale_xy.
    Stretch(usize),
    Rotate,
    Pan,
    Mark,
}

struct Drag {
    kind: Kind,
    layer: usize,
    start_screen: Pos2,
    start_canvas: Vec2,
    start_pose: plan::Pose,
    start_pos: Vec2,
    start_scale: f32,
    start_xy: Vec2,
    start_rot: f32,
    anchor_screen: Pos2,
    start_pan: egui::Vec2,
    /// The frame the layer's position lives in (its parents), at the start.
    parent: Affine,
    /// Canvas delta -> position delta in that frame.
    to_local: Affine,
    /// With several clips selected, a move shifts each one's whole position
    /// track (every key) instead of keying the playhead: their original keys
    /// and their canvas -> parent-frame map.
    group: Vec<(usize, Vec<Vec2>, Affine)>,
}

/// Shift a whole position track by the canvas delta d (all keys, or the
/// constant), through `to_local` into the layer's parent frame.
fn offset_track(app: &mut App, i: usize, orig: &[Vec2], to_local: &Affine, d: Vec2) {
    let d = to_local.apply_vec(d);
    for (k, v) in app.scene.layers[i].transform.position.keys.iter_mut().zip(orig) {
        k.v = [round2(v[0] + d[0]), round2(v[1] + d[1])];
    }
}

/// The layer's parent frame and the map from a canvas delta to a delta of
/// its position (the inverse of the frame's linear part).
fn parent_maps(app: &App, i: usize) -> (Affine, Affine) {
    let (pf, _) = plan::parent_frame(&app.scene, &app.scene.layers[i], app.t);
    let lin = Affine { c: 0.0, f: 0.0, ..pf };
    (pf, lin.invert().unwrap_or(Affine::IDENTITY))
}

fn group_of_selection(app: &App, lead: usize) -> Vec<(usize, Vec<Vec2>, Affine)> {
    if app.tl.clips.len() < 2 || !app.tl.clips.contains(&lead) {
        return vec![];
    }
    let picked: Vec<usize> = app.tl.clips.iter().copied().filter(|&i| i < app.scene.layers.len() && !app.scene.layers[i].locked).collect();
    // a child whose parent moves too already rides along
    let has_moving_parent = |i: usize| picked.iter().any(|&j| j != i && crate::fx_ui::descends_from(&app.scene, &app.scene.layers[i], &app.scene.layers[j].id));
    picked
        .iter()
        .copied()
        .filter(|&i| !has_moving_parent(i))
        .map(|i| (i, app.scene.layers[i].transform.position.keys.iter().map(|k| k.v).collect(), parent_maps(app, i).1))
        .collect()
}

#[derive(Clone, Copy)]
enum Guide {
    V(f32),
    H(f32),
}

/// Canvas px <-> screen points for this frame.
#[derive(Clone, Copy)]
struct View {
    rect: Rect,
    /// screen points per canvas px
    k: f32,
    cam: Affine,
    cam_inv: Affine,
}
impl View {
    fn to_screen(&self, p: Vec2) -> Pos2 {
        let c = self.cam.apply(p);
        pos2(self.rect.min.x + c[0] * self.k, self.rect.min.y + c[1] * self.k)
    }
    fn to_canvas(&self, s: Pos2) -> Vec2 {
        self.cam_inv.apply([(s.x - self.rect.min.x) / self.k, (s.y - self.rect.min.y) / self.k])
    }
}

const HANDLE: f32 = 6.0;
const ROT_ARM: f32 = 34.0;

/// The selected layer's outline corners (canvas px) and anchor at time t,
/// through its parents.
fn layer_corners(app: &App, i: usize) -> Option<([Vec2; 4], Vec2, plan::Pose)> {
    let l = app.scene.layers.get(i)?;
    let size = layer_size(app, i)?;
    let p = plan::pose_in(&app.scene, l, app.t);
    if l.parent.is_none() {
        // follows the projected quad when the layer is turned in 3D
        return Some((plan::layer_quad(&p, size, l.perspective), p.position, p));
    }
    let (pf, _) = plan::parent_frame(&app.scene, l, app.t);
    let quad = if plan::is_3d(&p) {
        plan::layer_quad(&p, size, l.perspective).map(|q| pf.apply(q))
    } else {
        let m = plan::layer_to_canvas(&app.scene, l, &p, size, app.t);
        [[0.0, 0.0], [size[0], 0.0], [size[0], size[1]], [0.0, size[1]]].map(|q| m.apply(q))
    };
    Some((quad, pf.apply(p.position), p))
}

/// The layer's own size, from the texture the last frame drew (or built now).
fn layer_size(app: &App, i: usize) -> Option<Vec2> {
    if let Some(p) = &app.last_plan {
        if let Some(it) = p.items.iter().find(|it| it.layer == i) {
            return Some(it.tex.size);
        }
    }
    match &app.scene.layers[i].kind {
        cutout_core::LayerKind::Solid(s) => Some(s.size),
        cutout_core::LayerKind::Shape(s) => Some(s.box_size()),
        cutout_core::LayerKind::Group(g) => Some(g.size),
        cutout_core::LayerKind::Shader(s) => Some(s.size),
        _ => None,
    }
}

/// Topmost layer whose pixels are under the output-space point.
fn pick(app: &App, out: Vec2, skip_above: Option<usize>) -> Option<usize> {
    let p = app.last_plan.as_ref()?;
    let mut seen_skip = skip_above.is_none();
    for it in p.items.iter().rev() {
        if !seen_skip {
            if Some(it.layer) == skip_above {
                seen_skip = true;
            }
            continue;
        }
        if app.scene.layers.get(it.layer).map_or(true, |l| l.locked) {
            continue;
        }
        let Some(q) = it.out_to_tex(out) else { continue };
        let (x, y) = (q[0].floor() as i64, q[1].floor() as i64);
        if x < 0 || y < 0 || x >= it.tex.w as i64 || y >= it.tex.h as i64 {
            continue;
        }
        let Some(l0) = it.tex.levels.first() else {
            // a comp drawn from its plan: its whole rectangle counts
            return Some(it.layer);
        };
        if l0.data[(y as usize * l0.w as usize + x as usize) * 4 + 3] > 24 {
            return Some(it.layer);
        }
    }
    None
}

pub fn stage(app: &mut App, ui: &mut egui::Ui) {
    if app.stage.zoom <= 0.0 {
        app.stage.zoom = 1.0;
    }
    let avail = ui.available_rect_before_wrap();
    let (cw, ch) = (app.scene.width as f32, app.scene.height as f32);
    let fit = ((avail.width() - 40.0) / cw).min((avail.height() - 40.0) / ch).max(0.05);
    let k = fit * app.stage.zoom;
    let size = vec2(cw * k, ch * k);
    let rect = Rect::from_center_size(avail.center() + app.stage.pan, size);
    let resp = ui.allocate_rect(avail, Sense::click_and_drag());
    // for drops from the Insert panel: where the canvas is on screen
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new("stage_canvas"), (rect, k)));

    app.interacting = app.stage.drag.is_some() || app.playing.is_some();
    app.redraw();

    let cam = if app.camera_on { plan::camera(&app.scene, app.t) } else { Affine::IDENTITY };
    let view = View { rect, k, cam, cam_inv: cam.invert().unwrap_or(Affine::IDENTITY) };
    let painter = ui.painter_at(avail);
    painter.rect_filled(rect.expand(1.0), 0.0, Color32::from_rgb(8, 8, 8));
    if let Some(id) = app.tex_id {
        painter.image(id, rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    }
    // covers show without the app's chrome (the profile grid has none): just the crop guide
    if app.show_safe && !crate::projects::in_cover(app) {
        let title = app.path.as_ref().and_then(|p| p.file_stem()).map_or("Untitled".to_string(), |s| s.to_string_lossy().replace('_', " "));
        crate::overlay::draw(&painter, view.rect, app.overlay, (cw, ch), "vishnusreels", &title, app.t, app.scene.duration);
    }
    if crate::projects::in_cover(app) {
        crate::projects::cover_guide(&painter, view.rect, (cw, ch));
    }

    // ------------------------------------------------ input
    let mods = ui.input(|i| i.modifiers);
    let hover = resp.hover_pos();
    let out_res = app.last_plan.as_ref().map_or(1.0, |p| p.res);
    let to_out = |s: Pos2| [(s.x - rect.min.x) / k * out_res, (s.y - rect.min.y) / k * out_res];
    app.stage.hover = hover.and_then(|h| rect.contains(h).then(|| pick(app, to_out(h), None)).flatten());

    // zoom with ⌘-scroll or pinch, pan with scroll / middle drag
    if resp.hovered() {
        let (scroll, zoom) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta()));
        if zoom != 1.0 {
            app.stage.zoom = (app.stage.zoom * zoom).clamp(0.2, 8.0);
        } else if scroll != egui::Vec2::ZERO && !mods.command {
            app.stage.pan += scroll;
        }
    }

    let handles = app.selected.and_then(|i| layer_corners(app, i)).map(|(c, a, p)| (c, a, p, c.map(|q| view.to_screen(q))));
    let press = ui.input(|i| i.pointer.press_origin());

    if resp.drag_started() {
        let start = press.unwrap_or_else(|| resp.interact_pointer_pos().unwrap_or_default());
        let middle = ui.input(|i| i.pointer.button_down(egui::PointerButton::Middle)) || mods.alt && mods.shift;
        let mut kind = None;
        let mut layer = app.selected.unwrap_or(0);
        if middle {
            kind = Some(Kind::Pan);
        } else if app.stage.mark_tool && app.selected.map_or(false, |i| is_image(app, i)) {
            kind = Some(Kind::Mark);
        } else if let (Some(i), Some((_, _, _, scr))) = (app.selected, handles) {
            let top_mid = pos2((scr[0].x + scr[1].x) / 2.0, (scr[0].y + scr[1].y) / 2.0);
            let up = rot_dir(&scr);
            let rot_h = top_mid + up * ROT_ARM;
            if rot_h.distance(start) < HANDLE + 4.0 && !app.scene.layers[i].locked {
                kind = Some(Kind::Rotate);
            } else if scr.iter().any(|c| c.distance(start) < HANDLE + 4.0) && !app.scene.layers[i].locked {
                kind = Some(Kind::Scale);
            } else if let Some(ax) = side_hit(&scr, start).filter(|_| !app.scene.layers[i].locked) {
                kind = Some(Kind::Stretch(ax));
            }
        }
        if kind.is_none() && rect.contains(start) {
            let hit = pick(app, to_out(start), None);
            // keep dragging the selected layer if the press is inside its box, even over others
            let inside_sel = handles.map_or(false, |(_, _, _, scr)| point_in_quad(start, &scr));
            match (inside_sel && app.selected.map_or(false, |i| !app.scene.layers[i].locked), hit) {
                (true, _) => kind = Some(Kind::Move),
                (false, Some(h)) => {
                    if !app.tl.clips.contains(&h) {
                        app.tl.clips = vec![h];
                    }
                    app.selected = Some(h);
                    layer = h;
                    kind = Some(Kind::Move);
                }
                _ => {}
            }
        }
        if let Some(kind) = kind {
            if kind != Kind::Pan {
                layer = app.selected.unwrap_or(layer);
            }
            let li = layer.min(app.scene.layers.len().saturating_sub(1));
            let (parent, to_local) = parent_maps(app, li);
            let l = &app.scene.layers[li];
            let p = plan::pose_in(&app.scene, l, app.t);
            app.stage.drag = Some(Drag {
                kind,
                layer,
                start_screen: start,
                start_canvas: view.to_canvas(start),
                start_pose: p,
                start_pos: l.transform.position.eval(app.t),
                start_scale: l.transform.scale.eval(app.t),
                start_xy: l.transform.scale_xy.as_ref().map_or([1.0, 1.0], |s| s.eval(app.t)),
                start_rot: l.transform.rotation.eval(app.t),
                anchor_screen: view.to_screen(parent.apply(p.position)),
                start_pan: app.stage.pan,
                parent,
                to_local,
                group: if kind == Kind::Move { group_of_selection(app, layer) } else { vec![] },
            });
        }
    }

    app.stage.guides.clear();
    if let (Some(d), Some(cur)) = (app.stage.drag.as_ref(), resp.interact_pointer_pos()) {
        let eps = app.frame_dt() * 0.5;
        let t = app.t;
        match d.kind {
            Kind::Pan => app.stage.pan = d.start_pan + (cur - d.start_screen),
            Kind::Mark => {
                let r = Rect::from_two_pos(d.start_screen, cur);
                painter.rect_stroke(r, 0.0, Stroke::new(1.5f32, Color32::from_rgb(255, 226, 64)), egui::StrokeKind::Middle);
            }
            Kind::Move => {
                let c = view.to_canvas(cur);
                let mut delta = [c[0] - d.start_canvas[0], c[1] - d.start_canvas[1]];
                if mods.shift {
                    if delta[0].abs() > delta[1].abs() {
                        delta[1] = 0.0
                    } else {
                        delta[0] = 0.0
                    }
                }
                if app.snap && !mods.command {
                    let (adj, guides) = snap_move(app, d, delta, 8.0 / (k * view.cam.a.abs().max(1e-3)));
                    delta[0] += adj[0];
                    delta[1] += adj[1];
                    app.stage.guides = guides;
                }
                if d.group.is_empty() {
                    // a child moves in its parent's frame
                    let dl = d.to_local.apply_vec(delta);
                    let v = [round2(d.start_pos[0] + dl[0]), round2(d.start_pos[1] + dl[1])];
                    app.scene.layers[d.layer].transform.position.set_at(t, v, eps, Ease::Smooth);
                } else {
                    let group = d.group.clone();
                    for (i, orig, to_local) in &group {
                        offset_track(app, *i, orig, to_local, delta);
                    }
                }
                app.edited();
            }
            Kind::Scale => {
                let r0 = d.start_screen.distance(d.anchor_screen).max(1.0);
                let r1 = cur.distance(d.anchor_screen);
                let mut s = d.start_scale * r1 / r0;
                if mods.shift {
                    s = (s * 20.0).round() / 20.0;
                }
                app.scene.layers[d.layer].transform.scale.set_at(t, (s * 1000.0).round() / 1000.0, eps, Ease::Smooth);
                app.edited();
            }
            Kind::Stretch(ax) => {
                // project the pointer onto the layer's own axis through the anchor
                if let Some((_, _, _, scr)) = handles {
                    let dir = if ax == 0 { scr[1] - scr[0] } else { scr[3] - scr[0] };
                    let dir = dir / dir.length().max(1e-3);
                    let p0 = (d.start_screen - d.anchor_screen).dot(dir);
                    let p1 = (cur - d.anchor_screen).dot(dir);
                    if p0.abs() > 2.0 {
                        let mut v = d.start_xy;
                        v[ax] = d.start_xy[ax] * p1 / p0;
                        if mods.shift {
                            v[ax] = (v[ax] * 20.0).round() / 20.0;
                        }
                        v[ax] = (v[ax] * 1000.0).round() / 1000.0;
                        let tr = &mut app.scene.layers[d.layer].transform;
                        tr.scale_xy.get_or_insert_with(|| cutout_core::Track::constant([1.0, 1.0])).set_at(t, v, eps, Ease::Smooth);
                        app.edited();
                    }
                }
            }
            Kind::Rotate => {
                let a0 = (d.start_screen - d.anchor_screen).angle();
                let a1 = (cur - d.anchor_screen).angle();
                let mut r = d.start_rot + (a1 - a0).to_degrees();
                if mods.shift {
                    r = (r / 15.0).round() * 15.0;
                }
                app.scene.layers[d.layer].transform.rotation.set_at(t, (r * 100.0).round() / 100.0, eps, Ease::Smooth);
                app.edited();
            }
        }
    }
    if resp.drag_stopped() || !ui.input(|i| i.pointer.any_down()) {
        let mark = app.stage.drag.as_ref().filter(|d| d.kind == Kind::Mark).map(|d| (d.layer, d.start_screen));
        if let (Some((layer, a)), Some(b)) = (mark, resp.interact_pointer_pos().or(hover)) {
            add_mark_box(app, layer, to_out(a), to_out(b));
        }
        app.stage.drag = None;
    }
    if !ui.ctx().wants_keyboard_input() && ui.input(|i| i.key_pressed(egui::Key::M) && i.modifiers.is_none()) {
        app.stage.mark_tool ^= true;
    }
    if app.stage.mark_tool {
        let txt = if app.selected.map_or(false, |i| is_image(app, i)) { "Mark tool (M): drag over a line to highlight it" } else { "Mark tool (M): select an image layer" };
        painter.text(avail.left_top() + vec2(10.0, 10.0), egui::Align2::LEFT_TOP, txt, egui::FontId::proportional(12.0), Color32::from_rgb(255, 226, 64));
    }

    if resp.clicked() {
        if let Some(h) = hover {
            let below = if mods.alt { app.selected } else { None };
            let hit = pick(app, to_out(h), below).or(if mods.alt { pick(app, to_out(h), None) } else { None });
            match hit {
                // shift/⌘-click adds or removes a clip from the selection
                Some(i) if mods.shift || mods.command => {
                    if let Some(k) = app.tl.clips.iter().position(|&c| c == i) {
                        app.tl.clips.remove(k);
                        app.selected = app.tl.clips.last().copied();
                    } else {
                        if let Some(s) = app.selected.filter(|s| !app.tl.clips.contains(s)) {
                            app.tl.clips.push(s);
                        }
                        app.tl.clips.push(i);
                        app.selected = Some(i);
                    }
                }
                Some(i) => {
                    app.selected = Some(i);
                    app.tl.clips = vec![i];
                }
                None => {
                    app.selected = None;
                    app.tl.clips.clear();
                }
            }
        }
    }

    // arrow keys nudge the selection
    if let Some(i) = app.selected {
        if !ui.ctx().wants_keyboard_input() && !app.scene.layers[i].locked {
            let step = if mods.shift { 10.0 } else { 1.0 };
            let mut d = [0.0f32, 0.0];
            ui.input(|inp| {
                if inp.key_pressed(egui::Key::ArrowLeft) {
                    d[0] -= step
                }
                if inp.key_pressed(egui::Key::ArrowRight) {
                    d[0] += step
                }
                if inp.key_pressed(egui::Key::ArrowUp) {
                    d[1] -= step
                }
                if inp.key_pressed(egui::Key::ArrowDown) {
                    d[1] += step
                }
            });
            let group = if d != [0.0, 0.0] { group_of_selection(app, i) } else { vec![] };
            if d != [0.0, 0.0] && !group.is_empty() {
                for (j, orig, to_local) in &group {
                    offset_track(app, *j, orig, to_local, d);
                }
                app.edited();
            } else if d != [0.0, 0.0] {
                let eps = app.frame_dt() * 0.5;
                let d = parent_maps(app, i).1.apply_vec(d);
                let tr = &mut app.scene.layers[i].transform.position;
                let v = tr.eval(app.t);
                tr.set_at(app.t, [v[0] + d[0], v[1] + d[1]], eps, Ease::Smooth);
                app.edited();
            }
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                app.selected = None;
            }
        }
    }

    // ------------------------------------------------ overlays
    let guide_col = Color32::from_rgb(255, 70, 200);
    for g in &app.stage.guides {
        match *g {
            Guide::V(x) => painter.line_segment([view.to_screen([x, 0.0]), view.to_screen([x, ch])], Stroke::new(1.0f32, guide_col)),
            Guide::H(y) => painter.line_segment([view.to_screen([0.0, y]), view.to_screen([cw, y])], Stroke::new(1.0f32, guide_col)),
        };
    }
    if let Some(hv) = app.stage.hover.filter(|h| Some(*h) != app.selected) {
        if let Some((c, _, _)) = layer_corners(app, hv) {
            let s: Vec<Pos2> = c.iter().map(|q| view.to_screen(*q)).collect();
            painter.add(egui::Shape::closed_line(s, Stroke::new(1.0f32, Color32::from_white_alpha(90))));
        }
    }
    for &j in app.tl.clips.iter().filter(|&&j| Some(j) != app.selected && j < app.scene.layers.len()) {
        if !app.scene.layers[j].visible_at(app.t) {
            continue;
        }
        if let Some((c, _, _)) = layer_corners(app, j) {
            let s: Vec<Pos2> = c.iter().map(|q| view.to_screen(*q)).collect();
            painter.add(egui::Shape::closed_line(s, Stroke::new(1.0f32, ACCENT.gamma_multiply(0.7))));
        }
    }
    if let Some(i) = app.selected {
        if let Some((c, a, _)) = layer_corners(app, i) {
            let scr: Vec<Pos2> = c.iter().map(|q| view.to_screen(*q)).collect();
            let locked = app.scene.layers[i].locked;
            let col = if locked { Color32::GRAY } else { ACCENT };
            painter.add(egui::Shape::closed_line(scr.clone(), Stroke::new(1.5f32, col)));
            if !locked {
                let arr = [scr[0], scr[1], scr[2], scr[3]];
                let top_mid = pos2((scr[0].x + scr[1].x) / 2.0, (scr[0].y + scr[1].y) / 2.0);
                let rot_h = top_mid + rot_dir(&arr) * ROT_ARM;
                painter.line_segment([top_mid, rot_h], Stroke::new(1.0f32, col));
                painter.circle(rot_h, HANDLE, Color32::from_rgb(30, 30, 30), Stroke::new(1.5f32, col));
                for p in &scr {
                    painter.rect(Rect::from_center_size(*p, vec2(HANDLE * 2.0, HANDLE * 2.0)), 1.0, Color32::from_rgb(30, 30, 30), Stroke::new(1.5f32, col), egui::StrokeKind::Middle);
                }
                for (m, _) in side_mids(&arr) {
                    painter.circle(m, HANDLE * 0.7, Color32::from_rgb(30, 30, 30), Stroke::new(1.2f32, col));
                }
            }
            let ap = view.to_screen(a);
            painter.circle_stroke(ap, 4.0, Stroke::new(1.5f32, col));
            painter.line_segment([ap - vec2(7.0, 0.0), ap + vec2(7.0, 0.0)], Stroke::new(1.0f32, col));
            painter.line_segment([ap - vec2(0.0, 7.0), ap + vec2(0.0, 7.0)], Stroke::new(1.0f32, col));
        }
    }
    // cursor feedback
    if let Some(h) = hover {
        if let (Some(i), Some((_, _, _, scr))) = (app.selected, handles) {
            if !app.scene.layers[i].locked {
                let top_mid = pos2((scr[0].x + scr[1].x) / 2.0, (scr[0].y + scr[1].y) / 2.0);
                if (top_mid + rot_dir(&scr) * ROT_ARM).distance(h) < HANDLE + 4.0 {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Alias);
                } else if scr.iter().any(|c| c.distance(h) < HANDLE + 4.0) {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeNwSe);
                } else if let Some(ax) = side_hit(&scr, h) {
                    ui.ctx().set_cursor_icon(if ax == 0 { egui::CursorIcon::ResizeHorizontal } else { egui::CursorIcon::ResizeVertical });
                } else if app.stage.hover.is_some() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                }
            }
        } else if app.stage.hover.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }
    if app.stage.drag.as_ref().map_or(false, |d| d.kind == Kind::Mark) || app.stage.mark_tool && hover.is_some() && app.stage.drag.is_none() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
    } else if app.stage.drag.is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    }
    // zoom readout + fit button
    let br = avail.right_bottom() - vec2(8.0, 8.0);
    let fit_rect = Rect::from_min_size(br - vec2(110.0, 20.0), vec2(110.0, 20.0));
    let txt = format!("{:.0}%   fit ⌘0", k * 100.0 * ui.ctx().pixels_per_point() / ui.ctx().pixels_per_point());
    painter.text(fit_rect.right_center(), egui::Align2::RIGHT_CENTER, txt, egui::FontId::monospace(11.0), Color32::from_gray(140));
    if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Num0)) {
        app.stage.zoom = 1.0;
        app.stage.pan = egui::Vec2::ZERO;
    }
}

fn is_image(app: &App, i: usize) -> bool {
    matches!(app.scene.layers.get(i).map(|l| &l.kind), Some(cutout_core::LayerKind::Image(_)))
}

/// Output px -> the image layer's source px (crop and flip undone), through
/// whatever the last frame drew (3D turn included).
fn out_to_source(app: &App, i: usize, out: Vec2) -> Option<Vec2> {
    let it = app.last_plan.as_ref()?.items.iter().find(|it| it.layer == i)?;
    let q = it.out_to_tex(out)?;
    let (mut x, y) = (q[0] - it.tex.origin[0], q[1] - it.tex.origin[1]);
    let cutout_core::LayerKind::Image(s) = &app.scene.layers[i].kind else { return None };
    if s.flip_x {
        x = it.tex.size[0] - x;
    }
    let c = s.crop.map_or([0.0, 0.0], |c| [c[0], c[1]]);
    Some([x + c[0], y + c[1]])
}

/// Add the dragged rectangle as a box of the layer's last highlight (making
/// one if needed), lit at once so it shows.
fn add_mark_box(app: &mut App, i: usize, a: Vec2, b: Vec2) {
    let (Some(p), Some(q)) = (out_to_source(app, i, a), out_to_source(app, i, b)) else { return };
    let bx = [p[0].min(q[0]), p[1].min(q[1]), (p[0] - q[0]).abs(), (p[1] - q[1]).abs()].map(|v| (v * 10.0).round() / 10.0);
    if bx[2] < 2.0 || bx[3] < 2.0 {
        return;
    }
    let cutout_core::LayerKind::Image(s) = &mut app.scene.layers[i].kind else { return };
    if s.marks.is_empty() {
        s.marks.push(cutout_core::marks::Mark::new(vec![]));
    }
    s.marks.last_mut().unwrap().boxes.push(bx);
    app.edited();
}

/// Midpoints of the outline's sides and the axis each stretches (0 = x, 1 = y).
fn side_mids(scr: &[Pos2; 4]) -> [(Pos2, usize); 4] {
    let mid = |a: Pos2, b: Pos2| pos2((a.x + b.x) / 2.0, (a.y + b.y) / 2.0);
    [(mid(scr[0], scr[1]), 1), (mid(scr[1], scr[2]), 0), (mid(scr[2], scr[3]), 1), (mid(scr[3], scr[0]), 0)]
}

/// Which side handle (if any) is under p: the axis it stretches.
fn side_hit(scr: &[Pos2; 4], p: Pos2) -> Option<usize> {
    side_mids(scr).iter().find(|(m, _)| m.distance(p) < HANDLE + 3.0).map(|(_, ax)| *ax)
}

fn round2(v: f32) -> f32 {
    (v * 100.0).round() / 100.0
}

/// Unit vector from the box's top edge outward ("up" for the rotation handle).
fn rot_dir(scr: &[Pos2; 4]) -> egui::Vec2 {
    let top = pos2((scr[0].x + scr[1].x) / 2.0, (scr[0].y + scr[1].y) / 2.0);
    let bot = pos2((scr[2].x + scr[3].x) / 2.0, (scr[2].y + scr[3].y) / 2.0);
    let v = top - bot;
    if v.length() < 1e-3 {
        vec2(0.0, -1.0)
    } else {
        v.normalized()
    }
}

fn point_in_quad(p: Pos2, q: &[Pos2; 4]) -> bool {
    let mut sign = 0.0f32;
    for i in 0..4 {
        let a = q[i];
        let b = q[(i + 1) % 4];
        let c = (b - a).x * (p - a).y - (b - a).y * (p - a).x;
        if c.abs() < 1e-6 {
            continue;
        }
        if sign == 0.0 {
            sign = c.signum();
        } else if c.signum() != sign {
            return false;
        }
    }
    true
}

/// Instagram Reels covers the bottom ~20% (handle, caption, buttons) and the
/// right-hand icon rail; the top ~12% has the Reels header.
/// Snap the moving layer's anchor and box edges to canvas centre, edges and the
/// safe-zone line. Returns the extra delta and the guides to draw.
fn snap_move(app: &App, d: &Drag, delta: Vec2, thresh: f32) -> (Vec2, Vec<Guide>) {
    let (cw, ch) = (app.scene.width as f32, app.scene.height as f32);
    let Some(size) = layer_size(app, d.layer) else { return ([0.0, 0.0], vec![]) };
    // the box where it started, on the canvas, moved by the canvas delta
    let p = d.start_pose;
    let pts = plan::layer_quad(&p, size, app.scene.layers[d.layer].perspective).map(|q| {
        let c = d.parent.apply(q);
        [c[0] + delta[0], c[1] + delta[1]]
    });
    let a = d.parent.apply(p.position);
    let anchor = [a[0] + delta[0], a[1] + delta[1]];
    let (x0, x1) = (pts.iter().map(|q| q[0]).fold(f32::MAX, f32::min), pts.iter().map(|q| q[0]).fold(f32::MIN, f32::max));
    let (y0, y1) = (pts.iter().map(|q| q[1]).fold(f32::MAX, f32::min), pts.iter().map(|q| q[1]).fold(f32::MIN, f32::max));
    let xs = [anchor[0], (x0 + x1) / 2.0, x0, x1];
    let ys = [anchor[1], (y0 + y1) / 2.0, y0, y1];
    let tx = [cw / 2.0, 0.0, cw];
    let ty = [ch / 2.0, 0.0, ch, ch * 0.8];
    let best = |vals: &[f32], targets: &[f32]| -> Option<(f32, f32)> {
        let mut b: Option<(f32, f32)> = None;
        for v in vals {
            for t in targets {
                let dd = t - v;
                if dd.abs() < thresh && b.map_or(true, |(x, _)| dd.abs() < x.abs()) {
                    b = Some((dd, *t));
                }
            }
        }
        b
    };
    let mut adj = [0.0, 0.0];
    let mut g = vec![];
    if let Some((dx, x)) = best(&xs, &tx) {
        adj[0] = dx;
        g.push(Guide::V(x));
    }
    if let Some((dy, y)) = best(&ys, &ty) {
        adj[1] = dy;
        g.push(Guide::H(y));
    }
    (adj, g)
}
