//! Inspector UI for shape layers, gradient fills, blend modes, glow and
//! non-uniform scale (stretch).

use crate::panels::{color_row, label, num, rgb_row, row_f32, row_vec2, switch};
use cutout_core::anim::{Track, Vec2};
use cutout_core::scene::{Layer, Transform};
use cutout_core::shape::{Blend, Cap, Fill, Glow, Gradient, Join, Linear, PathKind, Radial, Radius, ShapeSpec};
use eframe::egui::{self, RichText};
use egui_phosphor::regular as ph;

/// "+ Add > Shape" entries: (menu label, layer JSON).
pub const PRESETS: &[(&str, &str)] = &[
    ("Rectangle", r#"{"type":"shape","path":"rect","size":[400,240],"radius":16,"fill":[250,246,234,255],"stroke":[24,20,16,255],"stroke_width":5}"#),
    ("Ellipse", r#"{"type":"shape","path":"ellipse","size":[300,300],"fill":[214,52,40,255]}"#),
    ("Line", r#"{"type":"shape","path":"line","size":[400,40],"points":[[0,20],[400,20]],"stroke":[214,52,40,255],"stroke_width":9,"cap":"round"}"#),
    ("Check tick", r#"{"type":"shape","path":"polyline","points":[[0,60],[45,105],[130,0]],"stroke":[60,170,90,255],"stroke_width":16,"cap":"round","join":"round"}"#),
    ("Star", r#"{"type":"shape","path":"polygon","points":[[60,0],[74,46],[120,46],[83,74],[97,120],[60,92],[23,120],[37,74],[0,46],[46,46]],"fill":[255,253,232,255]}"#),
    ("Curve", r#"{"type":"shape","path":"cubic","points":[[0,150],[120,0],[280,300],[400,150]],"stroke":[24,20,16,255],"stroke_width":8,"cap":"round"}"#),
    ("Soft scrim", r#"{"type":"shape","path":"ellipse","size":[660,360],"fill":[10,8,6,150],"blur":50}"#),
    ("Spotlight", r#"{"type":"solid","color":[0,0,0,255],"size":[1080,1920],"fill":{"radial":{"center":[540,960],"radius":[300,300],"stops":[[0.0,[0,0,0,0]],[0.3,[0,0,0,0]],[1.0,[0,0,0,234]]]}}}"#),
];

/// Non-uniform scale: a switch, then a keyframeable X/Y row.
pub fn stretch_row(ui: &mut egui::Ui, tr: &mut Transform, t: f32, eps: f32) -> bool {
    let mut ch = false;
    if tr.scale_xy.is_none() {
        let mut on = false;
        if switch(ui, &mut on, "Stretch X / Y") {
            tr.scale_xy = Some(Track::constant([1.0, 1.0]));
            ch = true;
        }
        return ch;
    }
    let mut off = false;
    ui.horizontal(|ui| {
        ch |= row_vec2(ui, "Stretch", tr.scale_xy.as_mut().unwrap(), t, eps, 0.005);
        if ui.add(egui::Button::new(RichText::new(ph::X).size(11.0)).frame(false)).on_hover_text("Back to uniform scale").clicked() {
            off = true;
        }
    });
    if off {
        tr.scale_xy = None;
        ch = true;
    }
    ch
}

/// Blend mode and glow (the "Look" section).
pub fn blend_glow_ui(ui: &mut egui::Ui, l: &mut Layer, t: f32, eps: f32) -> bool {
    let mut ch = false;
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        label(ui, "Blend");
        egui::ComboBox::from_id_salt("blend").selected_text(l.blend.label()).show_ui(ui, |ui| {
            for b in Blend::ALL {
                ch |= ui.selectable_value(&mut l.blend, b, b.label()).changed();
            }
        });
    });
    ui.add_space(4.0);
    let mut on = l.glow.is_some();
    if switch(ui, &mut on, "Glow") {
        l.glow = on.then(Glow::default);
        ch = true;
    }
    if let Some(g) = &mut l.glow {
        ch |= rgb_row(ui, "Color", &mut g.color);
        ch |= num(ui, "Radius (px)", &mut g.radius, 0.2);
        g.radius = g.radius.clamp(0.0, 200.0);
        ch |= row_f32(ui, "Strength", &mut g.alpha, t, eps, 0.01, 0.0..=10.0);
    }
    ch
}

fn default_gradient(radial: bool, size: Vec2, c: [u8; 4]) -> Fill {
    let clear = [c[0], c[1], c[2], 0];
    let stops = vec![(0.0, c), (1.0, clear)];
    Fill::Gradient(if radial {
        Gradient::Radial(Radial { center: [size[0] / 2.0, size[1] / 2.0], radius: Radius::Round(size[0].min(size[1]) / 2.0), stops, invert: false })
    } else {
        Gradient::Linear(Linear { from: [0.0, 0.0], to: [0.0, size[1]], stops, invert: false })
    })
}

pub(crate) fn v2(ui: &mut egui::Ui, name: &str, v: &mut Vec2) -> bool {
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        label(ui, name);
        let a = ui.add_sized([62.0, 20.0], egui::DragValue::new(&mut v[0]).speed(1.0).prefix("X  ")).changed();
        let b = ui.add_sized([62.0, 20.0], egui::DragValue::new(&mut v[1]).speed(1.0).prefix("Y  ")).changed();
        a || b
    })
    .inner
}

/// Fill kind (flat / linear / radial) for a solid: flat means `fill: None`
/// (the solid's own color).
pub fn gradient_ui(ui: &mut egui::Ui, fill: &mut Option<Fill>, size: Vec2, color: [u8; 4]) -> bool {
    let mut ch = false;
    let cur = match fill {
        None | Some(Fill::Color(_)) | Some(Fill::Keyed(_)) => 0,
        Some(Fill::Gradient(Gradient::Linear(_))) => 1,
        Some(Fill::Gradient(Gradient::Radial(_))) => 2,
        Some(Fill::Gradient(Gradient::Noise(_) | Gradient::Nprand(_) | Gradient::Npnormal(_))) => 3,
        Some(Fill::Gradient(Gradient::Checker(_))) => 4,
        Some(Fill::Gradient(Gradient::Stripes(_))) => 5,
    };
    let mut pick = cur;
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        label(ui, "Fill");
        egui::ComboBox::from_id_salt("solid_fill").selected_text(FILL_KINDS[cur]).show_ui(ui, |ui| {
            for (i, n) in FILL_KINDS.iter().enumerate() {
                ui.selectable_value(&mut pick, i, *n);
            }
        });
    });
    if pick != cur {
        *fill = match pick {
            0 => None,
            k @ 1..=2 => Some(default_gradient(k == 2, size, color)),
            k => Some(pattern_fill(k, color)),
        };
        ch = true;
    }
    if let Some(f @ Fill::Gradient(_)) = fill {
        ch |= fill_ui(ui, f, "sg");
    }
    ch
}

pub const FILL_KINDS: [&str; 6] = ["flat", "linear", "radial", "noise", "checker", "stripes"];

/// A noise / checker / stripes fill running from dark to the layer's color.
pub fn pattern_fill(k: usize, color: [u8; 4]) -> Fill {
    let stops = vec![(0.0, [20, 18, 16, 255]), (1.0, color)];
    Fill::Gradient(match k {
        3 => Gradient::Noise(serde_json::from_value(serde_json::json!({ "stops": stops })).unwrap()),
        4 => Gradient::Checker(serde_json::from_value(serde_json::json!({ "stops": stops })).unwrap()),
        _ => Gradient::Stripes(serde_json::from_value(serde_json::json!({ "stops": stops })).unwrap()),
    })
}

/// Edit a fill in place: flat color or gradient parameters and stops.
pub fn fill_ui(ui: &mut egui::Ui, f: &mut Fill, salt: &str) -> bool {
    let mut ch = false;
    match f {
        Fill::Color(c) => ch |= color_row(ui, "Color", c),
        Fill::Keyed(_) => {
            ui.label(RichText::new("Keyed color (edit in the scene JSON)").weak());
        }
        Fill::Gradient(g) => {
            match g {
                Gradient::Linear(l) => {
                    ch |= v2(ui, "From", &mut l.from);
                    ch |= v2(ui, "To", &mut l.to);
                    ch |= switch(ui, &mut l.invert, "Invert");
                }
                Gradient::Radial(r) => {
                    ch |= v2(ui, "Center", &mut r.center);
                    let mut rr = r.radius.xy();
                    if v2(ui, "Radius", &mut rr) {
                        r.radius = if rr[0] == rr[1] { Radius::Round(rr[0]) } else { Radius::Oval(rr) };
                        ch = true;
                    }
                    ch |= switch(ui, &mut r.invert, "Invert (spotlight)");
                }
                Gradient::Noise(n) => {
                    ch |= num(ui, "Scale", &mut n.scale, 1.0);
                    let mut o = n.octaves as f32;
                    if num(ui, "Octaves", &mut o, 0.05) {
                        n.octaves = o.round().clamp(1.0, 10.0) as u32;
                        ch = true;
                    }
                    ch |= v2(ui, "Stretch", &mut n.stretch);
                    ch |= num(ui, "Speed", &mut n.speed, 0.01);
                    ch |= num(ui, "Seed", &mut n.seed, 1.0);
                    ch |= switch(ui, &mut n.invert, "Invert");
                }
                Gradient::Nprand(c) | Gradient::Npnormal(c) => {
                    ch |= num(ui, "Cell px", &mut c.scale, 0.05);
                    let mut sd = c.seed as f32;
                    if num(ui, "Seed", &mut sd, 1.0) {
                        c.seed = sd.max(0.0).round() as u64;
                        ch = true;
                    }
                    ch |= num(ui, "Mean", &mut c.mean, 0.005);
                    ch |= num(ui, "Sigma", &mut c.sigma, 0.005);
                    ch |= num(ui, "FPS", &mut c.fps, 0.1);
                    ch |= switch(ui, &mut c.invert, "Invert");
                }
                Gradient::Checker(c) => {
                    ch |= num(ui, "Size", &mut c.size, 0.5);
                    ch |= switch(ui, &mut c.invert, "Invert");
                }
                Gradient::Stripes(c) => {
                    ch |= num(ui, "Width", &mut c.width, 0.5);
                    ch |= num(ui, "Angle", &mut c.angle, 0.5);
                    ch |= num(ui, "Speed", &mut c.speed, 0.5);
                    ch |= switch(ui, &mut c.invert, "Invert");
                }
            }
            let stops = g.stops_mut();
            let mut del = None;
            for (k, (pos, c)) in stops.iter_mut().enumerate() {
                ui.push_id((salt, k), |ui| {
                    ui.horizontal(|ui| {
                        ui.add_space(24.0);
                        label(ui, if k == 0 { "Stops" } else { "" });
                        ch |= ui.add_sized([54.0, 20.0], egui::DragValue::new(pos).speed(0.005).range(0.0..=1.0).max_decimals(3)).changed();
                        ch |= ui.color_edit_button_srgba_unmultiplied(c).changed();
                        if ui.add(egui::Button::new(RichText::new(ph::X).size(11.0)).frame(false)).clicked() {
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
                ui.add_space(24.0 + crate::panels::LABEL_W);
                if ui.small_button(format!("{}  Stop", ph::PLUS)).clicked() {
                    let last = stops.last().map_or([0, 0, 0, 255], |s| s.1);
                    stops.push((1.0, last));
                    ch = true;
                }
            });
        }
    }
    ch
}

fn seed_points(path: PathKind, size: Vec2) -> Vec<Vec2> {
    let [w, h] = [size[0].max(10.0), size[1].max(10.0)];
    match path {
        PathKind::Line => vec![[0.0, h / 2.0], [w, h / 2.0]],
        PathKind::Polyline => vec![[0.0, h], [w / 2.0, 0.0], [w, h]],
        PathKind::Polygon => vec![[w / 2.0, 0.0], [w, h], [0.0, h]],
        PathKind::QuadBezier => vec![[0.0, h], [w / 2.0, 0.0], [w, h]],
        PathKind::Cubic => vec![[0.0, h / 2.0], [w / 3.0, 0.0], [2.0 * w / 3.0, h], [w, h / 2.0]],
        _ => vec![],
    }
}

pub fn shape_inspector(ui: &mut egui::Ui, s: &mut ShapeSpec, t: f32, eps: f32) -> bool {
    let mut ch = false;
    let before = s.path;
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        label(ui, "Path");
        egui::ComboBox::from_id_salt("shape_path").selected_text(s.path.label()).show_ui(ui, |ui| {
            for k in PathKind::ALL {
                ui.selectable_value(&mut s.path, k, k.label());
            }
        });
    });
    if s.path != before {
        if s.path.uses_points() && s.points.is_empty() {
            s.points = seed_points(s.path, s.box_size()).into_iter().map(Track::constant).collect();
        }
        if !s.path.uses_points() && s.size.is_const(&[0.0, 0.0]) {
            s.size = Track::constant(s.box_size());
        }
        ch = true;
    }
    ch |= crate::panels::row_vec2(ui, if s.path.uses_points() { "Box (0 = fit)" } else { "Size" }, &mut s.size, t, eps, 1.0);
    if s.path == PathKind::Rect {
        ch |= num(ui, "Corner radius", &mut s.radius, 0.5);
    }
    if s.path.uses_points() {
        let mut del = None;
        for (k, p) in s.points.iter_mut().enumerate() {
            ui.push_id(("pt", k), |ui| {
                ui.horizontal(|ui| {
                    ch |= row_vec2(ui, &format!("Point {}", k + 1), p, t, eps, 1.0);
                    if ui.add(egui::Button::new(RichText::new(ph::X).size(11.0)).frame(false)).clicked() {
                        del = Some(k);
                    }
                });
            });
        }
        if let Some(k) = del {
            s.points.remove(k);
            ch = true;
        }
        ui.horizontal(|ui| {
            ui.add_space(24.0 + crate::panels::LABEL_W);
            if ui.small_button(format!("{}  Point", ph::PLUS)).clicked() {
                let last = s.points.last().map_or([0.0, 0.0], |p| p.eval(t));
                s.points.push(Track::constant([last[0] + 40.0, last[1]]));
                ch = true;
            }
        });
        if matches!(s.path, PathKind::QuadBezier | PathKind::Cubic) {
            ch |= switch(ui, &mut s.closed, "Closed");
        }
    }
    ui.add_space(4.0);
    let mut has_fill = s.fill.is_some();
    if switch(ui, &mut has_fill, "Fill") {
        s.fill = has_fill.then_some(Fill::Color([214, 52, 40, 255]));
        ch = true;
    }
    let bsize = s.box_size_at(t);
    if let Some(f) = &mut s.fill {
        let cur = match f {
            Fill::Color(_) | Fill::Keyed(_) => 0,
            Fill::Gradient(Gradient::Linear(_)) => 1,
            Fill::Gradient(Gradient::Radial(_)) => 2,
            Fill::Gradient(Gradient::Noise(_) | Gradient::Nprand(_) | Gradient::Npnormal(_)) => 3,
            Fill::Gradient(Gradient::Checker(_)) => 4,
            Fill::Gradient(Gradient::Stripes(_)) => 5,
        };
        let mut pick = cur;
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            label(ui, "Kind");
            egui::ComboBox::from_id_salt("shape_fill").selected_text(FILL_KINDS[cur]).show_ui(ui, |ui| {
                for (i, n) in FILL_KINDS.iter().enumerate() {
                    ui.selectable_value(&mut pick, i, *n);
                }
            });
        });
        if pick != cur {
            let base = match f {
                Fill::Color(c) => *c,
                Fill::Keyed(k) => k.eval(t),
                Fill::Gradient(g) => g.stops().first().map_or([214, 52, 40, 255], |s| s.1),
            };
            *f = match pick {
                0 => Fill::Color(base),
                1 | 2 => default_gradient(pick == 2, bsize, base),
                k => pattern_fill(k, base),
            };
            ch = true;
        }
        ch |= fill_ui(ui, f, "shf");
    }
    let mut has_stroke = s.stroke.is_some();
    if switch(ui, &mut has_stroke, "Stroke") {
        s.stroke = has_stroke.then_some([24, 20, 16, 255]);
        ch = true;
    }
    if let Some(c) = &mut s.stroke {
        ch |= color_row(ui, "Color", c);
        ch |= crate::panels::row_f32(ui, "Width", &mut s.stroke_width, t, eps, 0.2, 0.0..=500.0);
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            label(ui, "Caps · joins");
            egui::ComboBox::from_id_salt("cap").width(70.0).selected_text(format!("{:?}", s.cap).to_lowercase()).show_ui(ui, |ui| {
                for c in [Cap::Butt, Cap::Round, Cap::Square] {
                    ch |= ui.selectable_value(&mut s.cap, c, format!("{c:?}").to_lowercase()).changed();
                }
            });
            egui::ComboBox::from_id_salt("join").width(70.0).selected_text(format!("{:?}", s.join).to_lowercase()).show_ui(ui, |ui| {
                for j in [Join::Miter, Join::Round, Join::Bevel] {
                    ch |= ui.selectable_value(&mut s.join, j, format!("{j:?}").to_lowercase()).changed();
                }
            });
        });
        ch |= row_f32(ui, "Trim", &mut s.trim, t, eps, 0.005, 0.0..=1.0);
    }
    ch |= num(ui, "Feather", &mut s.blur, 0.2);
    s.blur = s.blur.clamp(0.0, 200.0);
    ch
}
