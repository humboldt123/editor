//! Top bar, layer list and inspector.

use crate::{App, ACCENT};
use cutout_core::anim::{Ease, Track, Vec2};
use cutout_core::scene::{self, Adjust, Layer, LayerKind, Prop, Shadow, Sticker, Wobble};
use eframe::egui::{self, Color32, RichText};

pub fn top_bar(app: &mut App, ctx: &egui::Context) {
    egui::TopBottomPanel::top("top").exact_height(34.0).show(ctx, |ui| {
        ui.horizontal_centered(|ui| {
            if ui.button("Open…").on_hover_text("⌘O").clicked() {
                app.open_dialog();
            }
            if ui.button("Save").on_hover_text("⌘S").clicked() {
                app.save();
            }
            if ui.button("Save as…").on_hover_text("⌘⇧S").clicked() {
                app.save_as();
            }
            ui.separator();
            if ui.add_enabled(!app.history_empty(true), egui::Button::new("Undo")).on_hover_text("⌘Z").clicked() {
                app.undo();
            }
            if ui.add_enabled(!app.history_empty(false), egui::Button::new("Redo")).on_hover_text("⌘⇧Z").clicked() {
                app.redo();
            }
            ui.separator();
            let label = if app.playing.is_some() { "⏸" } else { "▶" };
            if ui.button(RichText::new(label).size(15.0)).on_hover_text("Play/pause (space)").clicked() {
                app.toggle_play();
            }
            let f = (app.t * app.scene.fps).round() as i64;
            ui.label(RichText::new(format!("{:5.2} s  ·  f {f}", app.t)).monospace().color(ACCENT));
            ui.separator();
            ui.toggle_value(&mut app.camera_on, "Camera").on_hover_text("Show the scene camera's push-in and shake");
            ui.toggle_value(&mut app.show_safe, "Safe zones").on_hover_text("Shade the parts of the frame Instagram's UI covers");
            ui.toggle_value(&mut app.snap, "Snap").on_hover_text("Snap to centre lines and safe zones (hold ⌘ while dragging to skip)");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(format!("{:.1} ms", app.draw_ms)).weak().monospace()).on_hover_text("Last full-resolution stage draw (CPU side)");
            });
        });
    });
}

pub fn bottom_bar(app: &mut App, ctx: &egui::Context) {
    egui::TopBottomPanel::bottom("status").exact_height(22.0).show(ctx, |ui| {
        ui.horizontal_centered(|ui| {
            if let Some(e) = app.errors.first() {
                ui.label(RichText::new(format!("⚠ {e}")).color(Color32::from_rgb(240, 120, 100)));
            } else {
                ui.label(RichText::new(&app.status).weak());
            }
        });
    });
}

impl App {
    pub fn history_empty(&self, undo: bool) -> bool {
        if undo {
            self.history.undo.is_empty()
        } else {
            self.history.redo.is_empty()
        }
    }
}

fn type_icon(l: &Layer) -> &'static str {
    match l.kind {
        LayerKind::Image(_) => "🖼",
        LayerKind::Solid(_) => "■",
        LayerKind::Text(_) => "T",
        LayerKind::Baked(_) => "🎞",
    }
}

pub fn layers_panel(app: &mut App, ctx: &egui::Context) {
    egui::SidePanel::left("layers").resizable(true).default_width(210.0).min_width(170.0).show(ctx, |ui| {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.heading("Layers");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.menu_button("＋", |ui| {
                    if ui.button("Image…").clicked() {
                        ui.close_menu();
                        add_image(app);
                    }
                    if ui.button("Text").clicked() {
                        ui.close_menu();
                        add_layer(app, "text", r#"{"type":"text","text":"New text","font":"serif","size":72,"color":[250,247,238,255],"box":{"fill":[14,14,14,255],"pad":[28,12]}}"#);
                    }
                    if ui.button("Solid").clicked() {
                        ui.close_menu();
                        add_layer(app, "solid", r#"{"type":"solid","color":[214,52,40,255],"size":[400,400]}"#);
                    }
                });
            });
        });
        ui.separator();
        let n = app.scene.layers.len();
        let mut action: Option<(usize, &str)> = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).max_height(ui.available_height() - 34.0).show(ui, |ui| {
            for i in (0..n).rev() {
                let sel = app.selected == Some(i);
                let l = &mut app.scene.layers[i];
                let vis_now = l.visible_at(app.t);
                ui.horizontal(|ui| {
                    let eye = if l.hidden { "◌" } else { "●" };
                    if ui.add(egui::Button::new(eye).frame(false)).on_hover_text("Hide/show").clicked() {
                        action = Some((i, "hide"));
                    }
                    let lock = if l.locked { "🔒" } else { "  " };
                    if ui.add(egui::Button::new(lock).frame(false)).on_hover_text("Lock: no dragging on the stage").clicked() {
                        action = Some((i, "lock"));
                    }
                    let mut txt = RichText::new(format!("{}  {}", type_icon(l), l.id));
                    if !vis_now {
                        txt = txt.weak();
                    }
                    let r = ui.selectable_label(sel, txt);
                    if r.clicked() {
                        action = Some((i, "select"));
                    }
                });
            }
        });
        ui.separator();
        ui.horizontal(|ui| {
            let has = app.selected.is_some();
            if ui.add_enabled(has, egui::Button::new("▲")).on_hover_text("Bring forward").clicked() {
                action = app.selected.map(|i| (i, "up"));
            }
            if ui.add_enabled(has, egui::Button::new("▼")).on_hover_text("Send backward").clicked() {
                action = app.selected.map(|i| (i, "down"));
            }
            if ui.add_enabled(has, egui::Button::new("⧉")).on_hover_text("Duplicate").clicked() {
                action = app.selected.map(|i| (i, "dup"));
            }
            if ui.add_enabled(has, egui::Button::new("🗑")).on_hover_text("Delete layer").clicked() {
                action = app.selected.map(|i| (i, "del"));
            }
        });
        if let Some((i, what)) = action {
            layer_action(app, i, what);
        }
    });
}

pub fn layer_action(app: &mut App, i: usize, what: &str) {
    let n = app.scene.layers.len();
    match what {
        "select" => app.selected = Some(i),
        "hide" => {
            app.scene.layers[i].hidden ^= true;
            app.edited();
        }
        "lock" => {
            app.scene.layers[i].locked ^= true;
            app.edited();
        }
        "up" if i + 1 < n => {
            app.scene.layers.swap(i, i + 1);
            app.selected = Some(i + 1);
            app.edited();
        }
        "down" if i > 0 => {
            app.scene.layers.swap(i, i - 1);
            app.selected = Some(i - 1);
            app.edited();
        }
        "dup" => {
            let mut l = app.scene.layers[i].clone();
            l.id = app.scene.fresh_id(&l.id);
            app.scene.layers.insert(i + 1, l);
            app.selected = Some(i + 1);
            app.edited();
        }
        "del" => {
            app.scene.layers.remove(i);
            app.selected = None;
            app.edited();
        }
        _ => {}
    }
}

fn add_layer(app: &mut App, base: &str, json: &str) {
    let mut v: serde_json::Value = serde_json::from_str(json).unwrap();
    let id = app.scene.fresh_id(base);
    v["id"] = id.into();
    v["transform"] = serde_json::json!({ "position": [app.scene.width as f32 / 2.0, app.scene.height as f32 / 2.0] });
    let mut l: Layer = serde_json::from_value(v).unwrap();
    l.t_in = app.quantize(app.t);
    if l.t_in == 0.0 || matches!(l.kind, LayerKind::Solid(_)) {
        l.t_in = 0.0;
    }
    if matches!(l.kind, LayerKind::Text(_)) {
        l.shadow = Some(Shadow { dx: 8.0, dy: 10.0, alpha: 0.5, ..Default::default() });
    }
    let at = app.selected.map_or(app.scene.layers.len(), |i| i + 1);
    app.scene.layers.insert(at, l);
    app.selected = Some(at);
    app.edited();
}

fn add_image(app: &mut App) {
    let dir = app.assets.root.join("assets/characters");
    let Some(p) = rfd::FileDialog::new().add_filter("image", &["png", "jpg", "jpeg"]).set_directory(dir).pick_file() else { return };
    let rel = app.rel(&p);
    let stem = p.file_stem().map_or("image".to_string(), |s| s.to_string_lossy().to_string());
    let json = serde_json::json!({ "type": "image", "path": rel }).to_string();
    add_layer(app, &stem, &json);
    // start cutouts at a sensible size with the kit look
    if let Some(i) = app.selected {
        if let Ok(src) = app.assets.source(&app.assets.resolve(&rel)) {
            let s = (700.0 / src.height().max(src.width()) as f32).min(1.0);
            let l = &mut app.scene.layers[i];
            l.transform.scale = Track::constant((s * 100.0).round() / 100.0);
            if src.pixels().any(|p| p[3] < 255) {
                l.sticker = Some(Sticker { width: (8.0 / s).round(), rough: (3.0 / s).round(), ..Default::default() });
                l.shadow = Some(Shadow::default());
            }
        }
    }
}

// ---------------------------------------------------------------- inspector

/// ◆ toggle + label for a keyframable property. Returns true if the toggle changed the track.
fn key_toggle<T: cutout_core::anim::Lerp + PartialEq>(ui: &mut egui::Ui, tr: &mut Track<T>, t: f32, eps: f32) -> bool {
    let at = tr.key_near(t, eps);
    let (sym, col) = match (at, tr.is_animated()) {
        (Some(_), _) => ("◆", ACCENT),
        (None, true) => ("◇", ACCENT),
        (None, false) => ("◇", Color32::GRAY),
    };
    let tip = if tr.is_animated() { "Add/remove a key at the playhead" } else { "Start animating: add a key at the playhead" };
    if ui.add(egui::Button::new(RichText::new(sym).color(col)).frame(false)).on_hover_text(tip).clicked() {
        match at {
            Some(i) if tr.keys.len() > 1 => {
                tr.keys.remove(i);
            }
            Some(_) => {}
            None => {
                let v = tr.eval(t);
                if !tr.is_animated() {
                    // the constant becomes a key at its own time 0 if we are not at 0
                    if tr.keys[0].t == 0.0 && t > eps {
                        tr.keys[0].ease = Ease::Smooth;
                    }
                }
                tr.add_key(t, v, eps, Ease::Smooth);
            }
        }
        return true;
    }
    false
}

fn row_f32(ui: &mut egui::Ui, label: &str, tr: &mut Track<f32>, t: f32, eps: f32, speed: f64, range: std::ops::RangeInclusive<f32>) -> bool {
    let mut ch = false;
    ui.horizontal(|ui| {
        ch |= key_toggle(ui, tr, t, eps);
        ui.add_sized([64.0, 18.0], egui::Label::new(label));
        let mut v = tr.eval(t);
        if ui.add(egui::DragValue::new(&mut v).speed(speed).range(range).max_decimals(3)).changed() {
            tr.set_at(t, v, eps, Ease::Smooth);
            ch = true;
        }
    });
    ch
}

fn row_vec2(ui: &mut egui::Ui, label: &str, tr: &mut Track<Vec2>, t: f32, eps: f32, speed: f64) -> bool {
    let mut ch = false;
    ui.horizontal(|ui| {
        ch |= key_toggle(ui, tr, t, eps);
        ui.add_sized([64.0, 18.0], egui::Label::new(label));
        let mut v = tr.eval(t);
        let a = ui.add(egui::DragValue::new(&mut v[0]).speed(speed).max_decimals(3).prefix("x "));
        let b = ui.add(egui::DragValue::new(&mut v[1]).speed(speed).max_decimals(3).prefix("y "));
        if a.changed() || b.changed() {
            tr.set_at(t, v, eps, Ease::Smooth);
            ch = true;
        }
    });
    ch
}

fn color_row(ui: &mut egui::Ui, label: &str, c: &mut [u8; 4]) -> bool {
    ui.horizontal(|ui| {
        ui.add_sized([86.0, 18.0], egui::Label::new(label));
        ui.color_edit_button_srgba_unmultiplied(c).changed()
    })
    .inner
}

fn rgb_row(ui: &mut egui::Ui, label: &str, c: &mut [u8; 3]) -> bool {
    ui.horizontal(|ui| {
        ui.add_sized([86.0, 18.0], egui::Label::new(label));
        ui.color_edit_button_srgb(c).changed()
    })
    .inner
}

fn num(ui: &mut egui::Ui, label: &str, v: &mut f32, speed: f64) -> bool {
    ui.horizontal(|ui| {
        ui.add_sized([86.0, 18.0], egui::Label::new(label));
        ui.add(egui::DragValue::new(v).speed(speed).max_decimals(3)).changed()
    })
    .inner
}

pub fn inspector(app: &mut App, ctx: &egui::Context) {
    egui::SidePanel::right("inspector").resizable(true).default_width(290.0).min_width(240.0).show(ctx, |ui| {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(4.0);
            let changed = match app.selected {
                Some(i) if i < app.scene.layers.len() => layer_inspector(app, ui, i),
                _ => scene_inspector(app, ui),
            };
            if changed {
                app.edited();
            }
        });
    });
}

fn scene_inspector(app: &mut App, ui: &mut egui::Ui) -> bool {
    let t = app.t;
    let eps = app.frame_dt() * 0.5;
    let root = app.assets.root.clone();
    let s = &mut app.scene;
    let mut ch = false;
    ui.heading("Scene");
    ui.horizontal(|ui| {
        ui.add_sized([86.0, 18.0], egui::Label::new("Canvas"));
        let cur = format!("{} × {}", s.width, s.height);
        egui::ComboBox::from_id_salt("canvas").selected_text(cur).show_ui(ui, |ui| {
            for (name, w, h) in [("9:16 Reel 1080×1920", 1080, 1920), ("16:9 1920×1080", 1920, 1080), ("1:1 1080×1080", 1080, 1080), ("4:5 1080×1350", 1080, 1350), ("16:9 4K 3840×2160", 3840, 2160)] {
                if ui.selectable_label(s.width == w && s.height == h, name).clicked() {
                    s.width = w;
                    s.height = h;
                    ch = true;
                }
            }
        });
    });
    ui.horizontal(|ui| {
        ui.add_sized([86.0, 18.0], egui::Label::new("Frame rate"));
        egui::ComboBox::from_id_salt("fps").selected_text(format!("{}", s.fps)).show_ui(ui, |ui| {
            for f in [24.0, 25.0, 30.0, 60.0] {
                ch |= ui.selectable_value(&mut s.fps, f, format!("{f}")).changed();
            }
        });
    });
    ch |= num(ui, "Duration (s)", &mut s.duration, 0.05);
    s.duration = s.duration.max(0.1);
    ch |= color_row(ui, "Background", &mut s.background);
    ui.separator();
    ui.label(RichText::new("Camera").strong());
    ch |= row_f32(ui, "Zoom", &mut s.camera.zoom, t, eps, 0.002, 0.2..=8.0);
    let mut has_focus = s.camera.focus.is_some();
    if ui.checkbox(&mut has_focus, "Zoom toward a point").changed() {
        s.camera.focus = has_focus.then(|| Track::constant([s.width as f32 / 2.0, s.height as f32 / 2.0]));
        ch = true;
    }
    if let Some(f) = &mut s.camera.focus {
        ch |= row_vec2(ui, "Focus", f, t, eps, 1.0);
    }
    ui.separator();
    ui.label(RichText::new("Effects").strong());
    ch |= num(ui, "Grain", &mut s.effects.grain, 0.01);
    ch |= num(ui, "Grain fps", &mut s.effects.grain_fps, 0.5);
    ch |= num(ui, "Vignette", &mut s.effects.vignette, 0.01);
    ui.separator();
    ui.label(RichText::new("Audio and words").strong());
    ch |= path_row(ui, "Audio", s.audio.as_ref().map(|a| a.path.clone()), &root, &["mp3", "wav", "m4a", "mp4", "aac"], |p| {
        s.audio = p.map(|path| scene::AudioRef { path, offset: 0.0 });
    });
    if let Some(a) = &mut s.audio {
        ch |= num(ui, "Audio offset", &mut a.offset, 0.01);
    }
    ch |= path_row(ui, "Words", s.words.as_ref().map(|a| a.path.clone()), &root, &["json"], |p| {
        s.words = p.map(|path| scene::WordsRef { path, offset: 0.0 });
    });
    if let Some(w) = &mut s.words {
        ch |= num(ui, "Words offset", &mut w.offset, 0.01);
    }
    ui.separator();
    ui.label(RichText::new("Notes").strong());
    ch |= ui.add(egui::TextEdit::multiline(&mut s.notes).desired_rows(4).desired_width(f32::INFINITY)).changed();
    ch
}

fn path_row(ui: &mut egui::Ui, label: &str, cur: Option<String>, root: &std::path::Path, exts: &[&str], mut set: impl FnMut(Option<String>)) -> bool {
    let mut ch = false;
    ui.horizontal(|ui| {
        ui.add_sized([86.0, 18.0], egui::Label::new(label));
        let shown = cur.as_deref().map(|p| p.rsplit('/').next().unwrap_or(p).to_string()).unwrap_or("none".into());
        if ui.button(shown).on_hover_text(cur.clone().unwrap_or_default()).clicked() {
            if let Some(p) = rfd::FileDialog::new().add_filter(label, exts).set_directory(root).pick_file() {
                set(Some(p.strip_prefix(root).unwrap_or(&p).display().to_string()));
                ch = true;
            }
        }
        if cur.is_some() && ui.small_button("✕").clicked() {
            set(None);
            ch = true;
        }
    });
    ch
}

fn layer_inspector(app: &mut App, ui: &mut egui::Ui, i: usize) -> bool {
    let t = app.t;
    let eps = app.frame_dt() * 0.5;
    let fps = app.scene.fps;
    let dur = app.scene.duration;
    let root = app.assets.root.clone();
    let taken: Vec<String> = app.scene.layers.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, l)| l.id.clone()).collect();
    let l = &mut app.scene.layers[i];
    let mut ch = false;
    ui.horizontal(|ui| {
        ui.heading(type_icon(l));
        let mut id = l.id.clone();
        if ui.add(egui::TextEdit::singleline(&mut id).desired_width(180.0)).changed() && !id.is_empty() && !taken.contains(&id) {
            l.id = id;
            ch = true;
        }
    });
    ui.horizontal(|ui| {
        ui.add_sized([86.0, 18.0], egui::Label::new("In / out (s)"));
        let mut tin = l.t_in;
        if ui.add(egui::DragValue::new(&mut tin).speed(1.0 / fps as f64).range(0.0..=dur).max_decimals(3)).changed() {
            l.t_in = tin;
            ch = true;
        }
        let mut has_out = l.t_out.is_some();
        if ui.checkbox(&mut has_out, "").on_hover_text("Leave before the end").changed() {
            l.t_out = has_out.then_some(dur);
            ch = true;
        }
        if let Some(o) = &mut l.t_out {
            ch |= ui.add(egui::DragValue::new(o).speed(1.0 / fps as f64).range(0.0..=dur).max_decimals(3)).changed();
        }
    });
    ui.separator();
    ui.label(RichText::new("Transform").strong());
    let tr = &mut l.transform;
    ch |= row_vec2(ui, "Position", &mut tr.position, t, eps, 1.0);
    ch |= row_f32(ui, "Scale", &mut tr.scale, t, eps, 0.005, -20.0..=20.0);
    ch |= row_f32(ui, "Rotation", &mut tr.rotation, t, eps, 0.25, -3600.0..=3600.0);
    ch |= row_f32(ui, "Opacity", &mut tr.opacity, t, eps, 0.01, 0.0..=1.0);
    ch |= row_vec2(ui, "Anchor", &mut tr.anchor, t, eps, 0.005);
    ch |= row_f32(ui, "Z", &mut tr.z, t, eps, 0.1, -100.0..=100.0);
    ui.separator();
    ch |= content_inspector(ui, &mut l.kind, &root, t, eps);
    ui.separator();
    ui.label(RichText::new("Look").strong());
    let mut st = l.sticker.is_some();
    if ui.checkbox(&mut st, "Sticker outline").changed() {
        l.sticker = st.then(Sticker::default);
        ch = true;
    }
    if let Some(s) = &mut l.sticker {
        ui.indent("st", |ui| {
            ch |= num(ui, "Width (px)", &mut s.width, 0.1);
            ch |= num(ui, "Rough", &mut s.rough, 0.1);
            ch |= rgb_row(ui, "Colour", &mut s.color);
            ui.horizontal(|ui| {
                ui.add_sized([86.0, 18.0], egui::Label::new("Seed"));
                ch |= ui.add(egui::DragValue::new(&mut s.seed)).changed();
            });
            s.width = s.width.clamp(0.0, 200.0);
            s.rough = s.rough.clamp(0.0, 60.0);
        });
    }
    let mut sh = l.shadow.is_some();
    if ui.checkbox(&mut sh, "Drop shadow").changed() {
        l.shadow = sh.then(Shadow::default);
        ch = true;
    }
    if let Some(s) = &mut l.shadow {
        ui.indent("sh", |ui| {
            ch |= num(ui, "Offset x", &mut s.dx, 0.5);
            ch |= num(ui, "Offset y", &mut s.dy, 0.5);
            ch |= num(ui, "Alpha", &mut s.alpha, 0.01);
            ch |= num(ui, "Blur", &mut s.blur, 0.1);
            ch |= rgb_row(ui, "Colour", &mut s.color);
            s.blur = s.blur.clamp(0.0, 40.0);
        });
    }
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(RichText::new("Wobble").strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("＋").on_hover_text("Add an idle sine bob/sway").clicked() {
                l.wobble.push(Wobble { prop: Prop::Y, amp: 4.0, hz: 0.27, phase: 0.0 });
                ch = true;
            }
        });
    });
    let mut del = None;
    for (k, w) in l.wobble.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt(("wob", k)).width(70.0).selected_text(format!("{:?}", w.prop).to_lowercase()).show_ui(ui, |ui| {
                for p in [Prop::X, Prop::Y, Prop::Rotation, Prop::Scale, Prop::Opacity] {
                    ch |= ui.selectable_value(&mut w.prop, p, format!("{p:?}").to_lowercase()).changed();
                }
            });
            ch |= ui.add(egui::DragValue::new(&mut w.amp).speed(0.05).prefix("amp ").max_decimals(3)).changed();
            ch |= ui.add(egui::DragValue::new(&mut w.hz).speed(0.005).prefix("Hz ").max_decimals(3)).changed();
            if ui.small_button("✕").clicked() {
                del = Some(k);
            }
        });
    }
    if let Some(k) = del {
        l.wobble.remove(k);
        ch = true;
    }
    ui.horizontal(|ui| {
        ui.label(RichText::new("Shake").strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("＋").on_hover_text("A decaying jolt at the playhead (impacts)").clicked() {
                l.shake.push(scene::Shake { t, amp: 14.0, dur: 0.3 });
                ch = true;
            }
        });
    });
    let mut del = None;
    for (k, s) in l.shake.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            ch |= ui.add(egui::DragValue::new(&mut s.t).speed(1.0 / fps as f64).prefix("at ").max_decimals(3)).changed();
            ch |= ui.add(egui::DragValue::new(&mut s.amp).speed(0.2).prefix("px ").max_decimals(1)).changed();
            ch |= ui.add(egui::DragValue::new(&mut s.dur).speed(0.01).prefix("s ").max_decimals(2)).changed();
            if ui.small_button("✕").clicked() {
                del = Some(k);
            }
        });
    }
    if let Some(k) = del {
        l.shake.remove(k);
        ch = true;
    }
    ch
}

fn content_inspector(ui: &mut egui::Ui, kind: &mut LayerKind, root: &std::path::Path, t: f32, eps: f32) -> bool {
    let mut ch = false;
    match kind {
        LayerKind::Image(s) => {
            ui.label(RichText::new("Image").strong());
            let mut p = Some(s.path.clone());
            ch |= path_row(ui, "File", p.clone(), root, &["png", "jpg", "jpeg"], |np| p = np);
            if let Some(np) = p {
                s.path = np;
            }
            ch |= ui.checkbox(&mut s.flip_x, "Flip horizontally").changed();
            let mut has_crop = s.crop.is_some();
            if ui.checkbox(&mut has_crop, "Crop").changed() {
                s.crop = has_crop.then_some([0.0, 0.0, 512.0, 512.0]);
                ch = true;
            }
            if let Some(c) = &mut s.crop {
                ui.horizontal(|ui| {
                    for (v, n) in c.iter_mut().zip(["x ", "y ", "w ", "h "]) {
                        ch |= ui.add(egui::DragValue::new(v).prefix(n).speed(1.0)).changed();
                    }
                });
            }
            ch |= adjust_ui(ui, &mut s.adjust);
        }
        LayerKind::Solid(s) => {
            ui.label(RichText::new("Solid").strong());
            ch |= color_row(ui, "Colour", &mut s.color);
            ch |= num(ui, "Width", &mut s.size[0], 1.0);
            ch |= num(ui, "Height", &mut s.size[1], 1.0);
            ch |= num(ui, "Corner radius", &mut s.radius, 0.5);
        }
        LayerKind::Text(s) => {
            ui.label(RichText::new("Text").strong());
            if s.lines.is_empty() {
                ch |= ui.add(egui::TextEdit::multiline(&mut s.text).desired_rows(2).desired_width(f32::INFINITY)).changed();
            } else {
                for l in &mut s.lines {
                    ch |= ui.text_edit_singleline(&mut l.text).changed();
                }
            }
            if s.text.contains('"') || s.lines.iter().any(|l| l.text.contains('"')) {
                ui.label(RichText::new("Straight \" in the text: use “ ” instead").color(Color32::from_rgb(240, 160, 90)));
            }
            ui.horizontal(|ui| {
                ui.add_sized([86.0, 18.0], egui::Label::new("Font"));
                egui::ComboBox::from_id_salt("font").selected_text(s.font.clone()).show_ui(ui, |ui| {
                    ch |= ui.selectable_value(&mut s.font, "serif".to_string(), "serif (Instrument Serif)").changed();
                    ch |= ui.selectable_value(&mut s.font, "mono".to_string(), "mono (Latin Modern Mono)").changed();
                });
            });
            ch |= num(ui, "Size", &mut s.size, 0.5);
            s.size = s.size.clamp(4.0, 600.0);
            ch |= num(ui, "Line height", &mut s.line_height, 0.01);
            ch |= color_row(ui, "Colour", &mut s.color);
            let mut has_box = s.bx.is_some();
            if ui.checkbox(&mut has_box, "Box").changed() {
                s.bx = has_box.then(|| scene::TextBox {
                    fill: [250, 246, 234, 255],
                    outline: Some([24, 20, 16, 255]),
                    outline_width: 3.0,
                    radius: 12.0,
                    pad: [24.0, 12.0],
                    min_size: None,
                    torn: false,
                });
                ch = true;
            }
            if let Some(b) = &mut s.bx {
                ui.indent("bx", |ui| {
                    ch |= color_row(ui, "Fill", &mut b.fill);
                    let mut has_ol = b.outline.is_some();
                    if ui.checkbox(&mut has_ol, "Outline").changed() {
                        b.outline = has_ol.then_some([24, 20, 16, 255]);
                        ch = true;
                    }
                    if let Some(o) = &mut b.outline {
                        ch |= color_row(ui, "Outline", o);
                        ch |= num(ui, "Outline px", &mut b.outline_width, 0.1);
                    }
                    ch |= num(ui, "Radius", &mut b.radius, 0.5);
                    ch |= num(ui, "Pad x", &mut b.pad[0], 0.5);
                    ch |= num(ui, "Pad y", &mut b.pad[1], 0.5);
                    ch |= ui.checkbox(&mut b.torn, "Torn paper edges").changed();
                });
            }
            let mut counter = s.value.is_some();
            if ui.checkbox(&mut counter, "Counter ({value} in the text)").changed() {
                s.value = counter.then(|| Track::constant(0.0));
                ch = true;
            }
            if let Some(v) = &mut s.value {
                ch |= row_f32(ui, "Value", v, t, eps, 1.0, -1e9..=1e9);
            }
        }
        LayerKind::Baked(s) => {
            ui.label(RichText::new("Baked frames").strong());
            ui.label(RichText::new(&s.path).weak());
            ch |= num(ui, "Frame rate", &mut s.fps, 0.1);
            ch |= num(ui, "Start (s)", &mut s.start, 0.01);
            ch |= ui.checkbox(&mut s.looped, "Loop").changed();
            if let Some(g) = &s.generator {
                ui.label(RichText::new(format!("generator: {g}")).weak().small());
            }
        }
    }
    ch
}

fn adjust_ui(ui: &mut egui::Ui, a: &mut Adjust) -> bool {
    let mut ch = false;
    ch |= num(ui, "Brightness", &mut a.brightness, 0.01);
    ch |= num(ui, "Saturation", &mut a.saturation, 0.01);
    ch |= num(ui, "Vignette", &mut a.vignette, 0.01);
    ch
}
