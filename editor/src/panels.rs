//! Top bar, transport, status line and inspector.

use crate::timeline::{icon_button, icon_toggle, T_DEFAULT, T_SUBDUED};
use crate::{App, ACCENT};
use cutout_core::cut::SIZES;
use cutout_core::anim::{Ease, Track, Vec2};
use cutout_core::scene::{self, Adjust, Layer, LayerKind, Prop, Shadow, Sticker, Wobble};
use eframe::egui::{self, pos2, vec2, Color32, Pos2, Rect, RichText, Sense, Stroke};
use egui_phosphor::regular as ph;

pub fn top_bar(app: &mut App, ctx: &egui::Context) {
    egui::TopBottomPanel::top("top")
        .exact_height(38.0)
        .frame(egui::Frame::new().fill(Color32::from_rgb(20, 24, 25)).inner_margin(egui::Margin::symmetric(8, 0)).stroke(Stroke::new(1.0f32, Color32::from_rgb(38, 43, 46))))
        .show(ctx, |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                if icon_button(ui, ph::FOLDER_OPEN, "Projects (⌘O)", true) {
                    app.browser.show();
                }
                if icon_button(ui, ph::FLOPPY_DISK, "Save (⌘S)", true) {
                    app.save();
                }
                ui.menu_button(RichText::new(ph::DOTS_THREE).size(16.0), |ui| {
                    if ui.button("Open file…").clicked() {
                        ui.close_menu();
                        app.open_dialog();
                    }
                    if ui.button("Save as…  ⌘⇧S").clicked() {
                        ui.close_menu();
                        app.save_as();
                    }
                    if ui.button("Reload from disk").clicked() {
                        ui.close_menu();
                        if let Some(p) = app.path.clone() {
                            app.open(&p);
                        }
                    }
                    if ui.button("Show in Finder").clicked() {
                        ui.close_menu();
                        if let Some(p) = &app.path {
                            let _ = std::process::Command::new("open").arg("-R").arg(p).spawn();
                        }
                    }
                });
                ui.add_space(8.0);
                if icon_button(ui, ph::ARROW_COUNTER_CLOCKWISE, "Undo (⌘Z)", !app.history_empty(true)) {
                    app.undo();
                }
                if icon_button(ui, ph::ARROW_CLOCKWISE, "Redo (⌘⇧Z)", !app.history_empty(false)) {
                    app.redo();
                }
                ui.add_space(8.0);
                icon_toggle(ui, &mut app.insert.open, ph::PLUS_SQUARE, "Insert: media, parts and effects from the project library (⌘I)");
                crate::projects::toolbar(app, ui);
                // scene name, centred
                let name = app.path.as_ref().and_then(|p| p.file_name()).map_or("untitled".into(), |n| n.to_string_lossy().to_string());
                let title = format!("{name}{}", if app.dirty { "  •" } else { "" });
                let r = ui.max_rect();
                ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, title, egui::FontId::proportional(12.5), T_DEFAULT);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let busy = app.export.is_some();
                    let label = match &app.export {
                        Some(e) => format!("{}  {}", ph::EXPORT, e.progress),
                        None => format!("{}  Export", ph::EXPORT),
                    };
                    let b = egui::Button::new(RichText::new(label).color(Color32::from_rgb(20, 16, 12)).strong()).fill(ACCENT).min_size(vec2(84.0, 24.0)).corner_radius(4.0);
                    if ui.add_enabled(!busy, b).on_hover_text("Save a video or GIF of this (as it is now, saved or not)").clicked() {
                        if crate::projects::in_cover(app) {
                            app.start_export();
                        } else {
                            app.show_export ^= true;
                        }
                    }
                    ui.add_space(6.0);
                    crate::update::button(app, ui);
                    icon_toggle(ui, &mut app.show_ai, ph::SPARKLE, "Ask Claude to edit this scene (⌘J)");
                    ui.add_space(4.0);
                    // playback: stage resolution while playing, and proxies
                    let res_label = format!("{}  {}", ph::MONITOR_PLAY, app.play_res.label());
                    ui.menu_button(RichText::new(res_label).size(11.5).color(T_DEFAULT), |ui| {
                        ui.label(RichText::new("Playback resolution").color(T_SUBDUED).size(10.5));
                        for r in crate::PlayRes::ALL {
                            let tip = match r {
                                crate::PlayRes::Auto => "Half size, a quarter when half can't keep up",
                                crate::PlayRes::Full => "Full size (paused is always full)",
                                crate::PlayRes::Half => "Half size while playing",
                                crate::PlayRes::Quarter => "Quarter size while playing",
                            };
                            if ui.selectable_label(app.play_res == r, r.label()).on_hover_text(tip).clicked() {
                                app.play_res = r;
                                ui.close_menu();
                            }
                        }
                        ui.separator();
                        ui.checkbox(&mut app.use_proxies, "Use proxies").on_hover_text("Play video from low-res copies in renders/proxies (made in the background when a scene opens). Paused frames and exports use the originals.");
                    })
                    .response
                    .on_hover_text("Playback resolution and proxies");
                    ui.add_space(4.0);
                    ui.label(RichText::new(format!("{:.1} ms", app.draw_ms)).color(T_SUBDUED).monospace().size(10.5)).on_hover_text("Last full-resolution stage draw");
                    ui.add_space(6.0);
                    let o = app.overlay.resolve(app.scene.width as f32, app.scene.height as f32);
                    ui.menu_button(RichText::new(ph::CARET_DOWN).size(11.0).color(T_SUBDUED), |ui| {
                        for v in crate::overlay::Overlay::ALL {
                            if ui.selectable_label(app.overlay == v, format!("{}  {}", v.icon(), v.label())).clicked() {
                                app.overlay = v;
                                app.show_safe = true;
                                ui.close_menu();
                            }
                        }
                    }).response.on_hover_text("Which app's UI to mock over the frame");
                    icon_toggle(ui, &mut app.show_safe, o.icon(), &format!("Show the {} UI over the frame (what it covers)", o.label()));
                    icon_toggle(ui, &mut app.camera_on, ph::VIDEO_CAMERA, "Preview through the scene camera (push-in, shake)");
                });
            });
        });
}

/// Play controls under the viewer.
pub fn transport(app: &mut App, ctx: &egui::Context) {
    egui::TopBottomPanel::bottom("transport")
        .exact_height(36.0)
        .frame(egui::Frame::new().fill(Color32::from_rgb(16, 19, 20)).inner_margin(egui::Margin::symmetric(10, 0)))
        .show(ctx, |ui| {
            let r = ui.max_rect();
            let fps = app.scene.fps;
            let secs = app.t;
            let tc = format!("{:02}:{:02}:{:02}", (secs / 60.0) as i32, secs as i32 % 60, (secs.fract() * fps).round() as i32 % fps.max(1.0) as i32);
            ui.painter().text(pos2(r.min.x + 12.0, r.center().y), egui::Align2::LEFT_CENTER, tc, egui::FontId::monospace(14.0), ACCENT);
            let d = app.scene.duration;
            ui.painter().text(
                pos2(r.min.x + 108.0, r.center().y),
                egui::Align2::LEFT_CENTER,
                format!("/ {:02}:{:02}:{:02}", (d / 60.0) as i32, d as i32 % 60, (d.fract() * fps).round() as i32 % fps.max(1.0) as i32),
                egui::FontId::monospace(11.0),
                T_SUBDUED,
            );
            let w = 5.0 * 30.0;
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_center_size(r.center(), vec2(w, 30.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
            let ui = &mut child;
            ui.spacing_mut().item_spacing.x = 2.0;
            let step = |app: &mut App, dt: f32| {
                if app.playing.is_some() {
                    app.toggle_play();
                }
                app.t = app.quantize(app.t + dt);
            };
            if icon_button(ui, ph::SKIP_BACK, "Start (Home) · previous key [", true) {
                step(app, -1e9);
            }
            if icon_button(ui, ph::CARET_LEFT, "Back one frame (,)", true) {
                step(app, -1.0 / fps);
            }
            let play = if app.playing.is_some() { ph::PAUSE } else { ph::PLAY };
            if ui.add(egui::Button::new(RichText::new(play).size(18.0).color(Color32::WHITE)).min_size(vec2(30.0, 26.0))).on_hover_text("Play / pause (space)").clicked() {
                app.toggle_play();
            }
            if icon_button(ui, ph::CARET_RIGHT, "Forward one frame (.)", true) {
                step(app, 1.0 / fps);
            }
            if icon_button(ui, ph::SKIP_FORWARD, "End (End) · next key ]", true) {
                step(app, 1e9);
            }
        });
}

pub fn bottom_bar(app: &mut App, ctx: &egui::Context) {
    egui::TopBottomPanel::bottom("status")
        .exact_height(22.0)
        .frame(egui::Frame::new().fill(Color32::from_rgb(16, 19, 20)).inner_margin(egui::Margin::symmetric(10, 0)))
        .show(ctx, |ui| {
            ui.horizontal_centered(|ui| {
                if let Some(e) = app.errors.first() {
                    ui.label(RichText::new(format!("{}  {e}", ph::WARNING)).color(Color32::from_rgb(240, 120, 100)).size(11.0));
                } else {
                    ui.label(RichText::new(&app.status).color(T_SUBDUED).size(11.0));
                }
                // what's going on in the background, and how playback is keeping up
                let mut bits: Vec<String> = vec![];
                bits.extend(crate::import::busy(app));
                if let Some(p) = app.proxies.status() {
                    bits.push(p);
                }
                if let Some(a) = &app.audio {
                    if a.is_mix() && a.busy() {
                        bits.push(if a.has_samples() { "Mixing audio (loudness pass)…".into() } else { "Mixing audio…".into() });
                    } else if a.loading() {
                        bits.push("Loading audio…".into());
                    }
                }
                if app.playing.is_some() && app.stats.fps > 0.0 {
                    bits.push(format!("{:.0} fps · {} dropped", app.stats.fps, app.stats.dropped_total));
                }
                if !bits.is_empty() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(bits.join("   ·   ")).color(T_DEFAULT).size(11.0));
                    });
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


/// Open a free track right above `t` (shifts everything at t+1 and up).
pub fn open_track_above(scene: &mut cutout_core::Scene, t: u32) -> u32 {
    scene.normalize_tracks();
    for l in &mut scene.layers {
        if let Some(k) = l.track.as_mut() {
            if *k > t {
                *k += 1;
            }
        }
    }
    t + 1
}

pub fn layer_action(app: &mut App, i: usize, what: &str) {
    let n = app.scene.layers.len();
    if i >= n {
        return;
    }
    if what != "select" && what != "hide" && what != "lock" {
        // key selections hold layer indices
        app.tl.sel.clear();
        app.tl.curve = None;
    }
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
        "dup" => {
            let mut l = app.scene.layers[i].clone();
            l.id = app.scene.fresh_id(&l.id);
            // a copy isn't tied to the original's partners
            l.link = None;
            let t = app.scene.track_of(i);
            l.track = Some(open_track_above(&mut app.scene, t));
            app.scene.layers.push(l);
            app.selected = Some(app.scene.layers.len() - 1);
            app.tl.clips = vec![app.scene.layers.len() - 1];
            app.edited();
        }
        "fit" | "fill" => {
            let root = app.assets.root.clone();
            if cutout_core::cut::fit_layer(&mut app.scene, &root, i, what == "fill") {
                app.edited();
            }
        }
        "split" | "split_one" => {
            let t = app.quantize(app.t);
            // linked clips (a video and its detached audio) split together
            let new = cutout_core::link::split(&mut app.scene, i, t, what == "split");
            if new.is_empty() {
                app.status = "move the playhead inside the clip to split it".into();
                return;
            }
            app.selected = Some(new[0]);
            app.tl.clips = new;
            app.edited();
        }
        "detach" => {
            let root = app.assets.root.clone();
            match cutout_core::link::detach_audio(&mut app.scene, &root, i) {
                Ok(ai) => {
                    let al = &app.scene.layers[ai];
                    app.status = format!("detached {} (linked: ⌘L unlinks, ⌥-drag moves one)", al.id) + if al.hidden { "; muted like the video's audio was, the eye unmutes it" } else { "" };
                    app.selected = Some(ai);
                    app.tl.clips = vec![ai];
                    app.edited();
                }
                Err(e) => app.status = format!("{e:#}"),
            }
        }
        "reattach" => match cutout_core::link::reattach_audio(&mut app.scene, i) {
            Ok((vi, notes)) => {
                app.status = if notes.is_empty() { format!("audio back in {}", app.scene.layers[vi].id) } else { format!("audio back in {}: {}", app.scene.layers[vi].id, notes.join("; ")) };
                app.selected = Some(vi);
                app.tl.clips = vec![vi];
                app.edited();
            }
            Err(e) => app.status = format!("{e:#}"),
        },
        "mute" => {
            let l = &mut app.scene.layers[i];
            match (&l.kind, &mut l.audio) {
                (LayerKind::Audio(_), _) => l.hidden ^= true,
                (LayerKind::Baked(_), Some(a)) => a.mute ^= true,
                // a silent video: "unmute" turns its audio on
                (LayerKind::Baked(_), None) => l.audio = Some(cutout_core::mix::LayerAudio::default()),
                _ => return,
            }
            app.edited();
        }
        "link" => {
            let mut v = app.tl.clips.clone();
            if !v.contains(&i) {
                v = vec![i];
            }
            let linked = cutout_core::link::toggle_link(&mut app.scene, &v);
            app.status = if linked {
                "linked: they move, trim and split together".into()
            } else if v.len() < 2 && app.scene.layers[i].link.is_none() && cutout_core::link::partners(&app.scene, i).is_empty() {
                "select two or more clips (shift-click) to link them".into()
            } else {
                "unlinked".into()
            };
            app.edited();
        }
        "del" => {
            // with its linked partners, like a real editor
            let who = cutout_core::link::with_partners(&app.scene, &[i]);
            cutout_core::cut::remove(&mut app.scene, &who, app.ripple);
            app.selected = None;
            app.tl.clips.clear();
            app.edited();
        }
        _ => {}
    }
}

pub fn add_layer(app: &mut App, base: &str, json: &str) {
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
        l.shadow = Some(Shadow::new(8.0, 10.0, 0.5));
    }
    // new clips go on a fresh track above the selected one (or on top)
    let above = app.selected.map_or(app.scene.track_count().saturating_sub(1) as i64, |i| app.scene.track_of(i) as i64);
    l.track = Some(if above < 0 { 0 } else { open_track_above(&mut app.scene, above as u32) });
    app.scene.layers.push(l);
    let at = app.scene.layers.len() - 1;
    app.selected = Some(at);
    app.tl.clips = vec![at];
    app.edited();
}

pub fn add_image(app: &mut App) {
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

/// A sound file as an audio layer (sound-effects bus) at the playhead,
/// as long as the file (or to the end of the scene).
pub fn add_audio(app: &mut App) {
    let dir = app.assets.root.join("assets/audio");
    let dir = if dir.is_dir() { dir } else { app.assets.root.clone() };
    let Some(p) = rfd::FileDialog::new().add_filter("audio", &["wav", "mp3", "m4a", "aac", "flac", "ogg", "mp4", "mov"]).set_directory(dir).pick_file() else { return };
    let dur = std::process::Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0"])
        .arg(&p)
        .output()
        .ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<f32>().ok())
        .unwrap_or(0.0);
    let rel = app.rel(&p);
    let stem = p.file_stem().map_or("audio".to_string(), |s| s.to_string_lossy().to_string());
    let json = serde_json::json!({ "type": "audio", "path": rel, "bus": "sfx" }).to_string();
    add_layer(app, &stem, &json);
    if let Some(i) = app.selected {
        let l = &mut app.scene.layers[i];
        if dur > 0.0 && l.t_in + dur < app.scene.duration {
            l.t_out = Some(l.t_in + dur);
        }
        app.edited();
    }
}

/// Another scene as a layer (a comp): it fills the canvas at scale 1 and
/// lasts as long as that scene does.
pub fn add_comp(app: &mut App) {
    let dir = cutout_core::project::scenes_dir(&app.assets.root).unwrap_or_else(|| app.assets.root.clone());
    let Some(p) = rfd::FileDialog::new().add_filter("scene", &["json"]).set_directory(dir).pick_file() else { return };
    let sub = match cutout_core::Scene::load(&p) {
        Ok(s) => s,
        Err(e) => {
            app.status = format!("{e:#}");
            return;
        }
    };
    if app.path.as_ref().and_then(|q| std::fs::canonicalize(q).ok()) == std::fs::canonicalize(&p).ok() {
        app.status = "a scene can't include itself".into();
        return;
    }
    let rel = app.rel(&p);
    let stem = p.file_stem().map_or("comp".to_string(), |s| s.to_string_lossy().to_string());
    let json = serde_json::json!({ "type": "comp", "path": rel }).to_string();
    add_layer(app, &stem, &json);
    if let Some(i) = app.selected {
        let (cw, ch) = (app.scene.width as f32, app.scene.height as f32);
        let l = &mut app.scene.layers[i];
        let s = (cw / sub.width as f32).min(ch / sub.height as f32);
        if (s - 1.0).abs() > 1e-3 {
            l.transform.scale = Track::constant((s * 1000.0).round() / 1000.0);
        }
        if l.t_in + sub.duration < app.scene.duration {
            l.t_out = Some(l.t_in + sub.duration);
        }
        app.edited();
    }
}

// ---------------------------------------------------------------- inspector

pub(crate) const LABEL_W: f32 = 74.0;

/// Ask the app to move the playhead (from widgets that can't reach `App`).
fn request_jump(ui: &egui::Ui, t: f32) {
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new("jump_t"), t));
}
pub fn take_jump(ctx: &egui::Context) -> Option<f32> {
    ctx.data_mut(|d| d.remove_temp::<f32>(egui::Id::new("jump_t")))
}

pub(crate) fn label(ui: &mut egui::Ui, text: &str) {
    ui.add_sized([LABEL_W, 20.0], egui::Label::new(RichText::new(text).color(T_SUBDUED).size(11.5)).truncate());
}

/// Rive-style key buttons: ◀ previous key, ◆ (grey: not animated, outline:
/// animated, filled: key here), ▶ next key.
fn key_nav<T: cutout_core::anim::Lerp + PartialEq>(ui: &mut egui::Ui, tr: &mut Track<T>, t: f32, eps: f32) -> bool {
    let animated = tr.is_animated();
    let at = if animated { tr.key_near(t, eps) } else { None };
    let mut changed = false;
    let small = |ui: &mut egui::Ui, icon: &str, on: bool, tip: &str| -> bool {
        let col = if on { T_DEFAULT } else { Color32::from_rgb(55, 62, 66) };
        ui.add_enabled(on, egui::Button::new(RichText::new(icon).size(11.0).color(col)).frame(false).min_size(vec2(12.0, 20.0))).on_hover_text(tip).clicked()
    };
    let prev = tr.keys.iter().rev().map(|k| k.t).find(|&k| animated && k < t - eps);
    let next = tr.keys.iter().map(|k| k.t).find(|&k| animated && k > t + eps);
    if small(ui, ph::CARET_LEFT, prev.is_some(), "Previous key") {
        request_jump(ui, prev.unwrap());
    }
    let (rect, resp) = ui.allocate_exact_size(vec2(16.0, 20.0), Sense::click());
    let c = rect.center();
    let col = if animated { ACCENT } else { Color32::from_rgb(110, 118, 122) };
    let fill = if at.is_some() { col } else { Color32::TRANSPARENT };
    let r = if resp.hovered() { 5.5 } else { 4.8 };
    ui.painter().add(egui::Shape::convex_polygon(vec![c + vec2(0.0, -r), c + vec2(r, 0.0), c + vec2(0.0, r), c + vec2(-r, 0.0)], fill, Stroke::new(1.3f32, col)));
    let tip = match (animated, at.is_some()) {
        (false, _) => "Animate: add a key at the playhead",
        (true, true) => "Remove this key",
        (true, false) => "Add a key at the playhead",
    };
    if resp.on_hover_text(tip).clicked() {
        match at {
            Some(i) if tr.keys.len() > 1 => {
                tr.keys.remove(i);
                if tr.keys.len() == 1 {
                    tr.keys[0].t = 0.0;
                }
            }
            Some(_) => {}
            None => {
                let v = tr.eval_keys(t); // the keys alone: an expression keeps working on top
                if !animated && tr.keys[0].t == 0.0 && t > eps {
                    tr.keys[0].ease = Ease::Smooth;
                }
                tr.add_key(t, v, eps, Ease::Smooth);
            }
        }
        changed = true;
    }
    if small(ui, ph::CARET_RIGHT, next.is_some(), "Next key") {
        request_jump(ui, next.unwrap());
    }
    changed
}

pub(crate) fn field<'a>(v: &'a mut f32, speed: f64, prefix: &str) -> egui::DragValue<'a> {
    egui::DragValue::new(v).speed(speed).max_decimals(3).prefix(prefix)
}

pub(crate) fn row_f32(ui: &mut egui::Ui, name: &str, tr: &mut Track<f32>, t: f32, eps: f32, speed: f64, range: std::ops::RangeInclusive<f32>) -> bool {
    row_f32_ex(ui, name, "", tr, t, eps, speed, range, None)
}

/// A keyframeable number row: ◀ ◆ ▶, the name (hover: `help`), ƒ, then the
/// value (and a slider over `slider` if given), or the expression when it has one.
#[allow(clippy::too_many_arguments)]
pub(crate) fn row_f32_ex(ui: &mut egui::Ui, name: &str, help: &str, tr: &mut Track<f32>, t: f32, eps: f32, speed: f64, range: std::ops::RangeInclusive<f32>, slider: Option<std::ops::RangeInclusive<f32>>) -> bool {
    let mut ch = false;
    let mut errs = vec![];
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ch |= key_nav(ui, tr, t, eps);
        label_help(ui, name, help);
        ch |= expr_toggle(ui, tr, t);
        if tr.has_expr() {
            let (c, e) = expr_fields(ui, tr, t);
            ch |= c;
            errs = e;
            return;
        }
        let mut v = tr.eval(t);
        let resp = ui.add_sized([86.0, 20.0], field(&mut v, speed, "").range(range.clone()));
        let mut moved = resp.changed();
        if name == "Rotation" {
            moved |= dial(ui, &mut v);
        }
        if name == "Opacity" {
            moved |= ui.add(egui::Slider::new(&mut v, 0.0..=1.0).show_value(false)).changed();
        } else if let Some(sl) = &slider {
            ui.spacing_mut().slider_width = (ui.available_width() - 24.0).clamp(30.0, 90.0);
            moved |= ui.add(egui::Slider::new(&mut v, sl.clone()).show_value(false).clamping(egui::SliderClamping::Never)).changed();
        }
        if moved {
            tr.set_at(t, v.clamp(*range.start(), *range.end()), eps, Ease::Smooth);
            ch = true;
        }
    });
    expr_errors(ui, &errs);
    ch
}

pub(crate) fn row_vec2(ui: &mut egui::Ui, name: &str, tr: &mut Track<Vec2>, t: f32, eps: f32, speed: f64) -> bool {
    row_vec2_ex(ui, name, "", tr, t, eps, speed)
}

pub(crate) fn row_vec2_ex(ui: &mut egui::Ui, name: &str, help: &str, tr: &mut Track<Vec2>, t: f32, eps: f32, speed: f64) -> bool {
    let mut ch = false;
    let mut errs = vec![];
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ch |= key_nav(ui, tr, t, eps);
        label_help(ui, name, help);
        ch |= expr_toggle(ui, tr, t);
        if tr.has_expr() {
            let (c, e) = expr_fields(ui, tr, t);
            ch |= c;
            errs = e;
            return;
        }
        let mut v = tr.eval(t);
        let a = ui.add_sized([62.0, 20.0], field(&mut v[0], speed, "X  "));
        let b = ui.add_sized([62.0, 20.0], field(&mut v[1], speed, "Y  "));
        if a.changed() || b.changed() {
            tr.set_at(t, v, eps, Ease::Smooth);
            ch = true;
        }
    });
    expr_errors(ui, &errs);
    ch
}

/// The row label, with a tooltip when there is help text.
fn label_help(ui: &mut egui::Ui, text: &str, help: &str) {
    let r = ui.add_sized([LABEL_W, 20.0], egui::Label::new(RichText::new(text).color(T_SUBDUED).size(11.5)).truncate());
    if !help.is_empty() {
        r.on_hover_text(help);
    }
}

/// A number as short expression text (no trailing zeros).
fn num_text(v: f32) -> String {
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.to_string() }
}

/// The ƒ button: on seeds an expression (the current value, or `value` when
/// the track is keyed so the keys keep driving it); off drops the expression
/// and leaves the keys.
fn expr_toggle<T: cutout_core::anim::Lerp>(ui: &mut egui::Ui, tr: &mut Track<T>, t: f32) -> bool {
    use cutout_core::expr::{ExprSrc, NumOrStr};
    let on = tr.has_expr();
    let col = if on { ACCENT } else { Color32::from_rgb(110, 118, 122) };
    let tip = if on { "Expression (on): click to go back to the keyed value" } else { "Expression" };
    if !ui.add(egui::Button::new(RichText::new("ƒ").size(13.0).italics().color(col)).frame(false).min_size(vec2(12.0, 20.0))).on_hover_text(tip).clicked() {
        return false;
    }
    if on {
        tr.set_expr(None);
    } else {
        let v = tr.eval(t);
        let comp = |i: usize| if tr.is_animated() { "value".to_string() } else { num_text(v.comp(i)) };
        let src = if T::dims() == 1 { ExprSrc::One(comp(0)) } else { ExprSrc::Many((0..T::dims()).map(|i| NumOrStr::Str(comp(i))).collect()) };
        tr.set_expr(Some(src));
    }
    true
}

/// The expression's source (one field, or one per component), then its value
/// at the playhead. Returns (changed, errors marked under their source).
fn expr_fields<T: cutout_core::anim::Lerp + crate::keys::ValueText>(ui: &mut egui::Ui, tr: &mut Track<T>, t: f32) -> (bool, Vec<String>) {
    use cutout_core::expr::{ExprSrc, NumOrStr};
    let Some(e) = tr.expr.clone() else { return (false, vec![]) };
    let mut ch = false;
    let edit = |ui: &mut egui::Ui, s: &mut String, w: f32| ui.add(egui::TextEdit::singleline(s).code_editor().desired_width(w).hint_text("expression")).on_hover_text("t: scene time · lt: layer time · value: the keyed value · wiggle(f, a), noise(x), ...").changed();
    match &e.src {
        ExprSrc::One(src) => {
            let mut s = src.clone();
            if edit(ui, &mut s, 120.0) {
                tr.set_expr(Some(ExprSrc::One(s)));
                ch = true;
            }
        }
        ExprSrc::Many(v) => {
            let mut comps = v.clone();
            let mut any = false;
            for c in comps.iter_mut() {
                let mut s = match c {
                    NumOrStr::Str(s) => s.clone(),
                    NumOrStr::Num(x) => num_text(*x),
                };
                if edit(ui, &mut s, 58.0) {
                    *c = NumOrStr::Str(s);
                    any = true;
                }
            }
            if any {
                tr.set_expr(Some(ExprSrc::Many(comps)));
                ch = true;
            }
        }
    }
    ui.label(RichText::new(format!("= {}", tr.eval(t).text())).weak().monospace().size(10.5)).on_hover_text("Value at the playhead");
    let errs = tr.expr.as_ref().map_or(vec![], |e| e.errors().into_iter().map(|(src, err)| err.marked(&src)).collect());
    (ch, errs)
}

fn expr_errors(ui: &mut egui::Ui, errs: &[String]) {
    for e in errs {
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            ui.label(RichText::new(e).color(Color32::from_rgb(220, 90, 80)).monospace().size(10.5));
        });
    }
}

/// A small knob: drag around it to rotate (shift snaps to 15°).
fn dial(ui: &mut egui::Ui, deg: &mut f32) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::drag());
    let c = rect.center();
    let p = ui.painter();
    let hot = resp.hovered() || resp.dragged();
    p.circle(c, 9.5, Color32::from_rgb(38, 43, 46), Stroke::new(1.0f32, if hot { T_DEFAULT } else { Color32::from_rgb(70, 78, 82) }));
    let a = deg.to_radians();
    let dir = vec2(a.sin(), -a.cos());
    p.line_segment([c, c + dir * 8.0], Stroke::new(1.6f32, ACCENT));
    p.circle_filled(c, 1.6, T_DEFAULT);
    let mut ch = false;
    if resp.dragged() {
        if let Some(pp) = resp.interact_pointer_pos() {
            let prev = pp - resp.drag_delta();
            let ang = |q: Pos2| (q.x - c.x).atan2(-(q.y - c.y)).to_degrees();
            let mut d = ang(pp) - ang(prev);
            if d > 180.0 {
                d -= 360.0;
            }
            if d < -180.0 {
                d += 360.0;
            }
            *deg += d;
            if ui.input(|i| i.modifiers.shift) {
                *deg = (*deg / 15.0).round() * 15.0;
            }
            ch = d != 0.0;
        }
    }
    resp.on_hover_text("Drag around to rotate · shift: 15° steps");
    ch
}

/// An iOS-style switch with a label column, for on/off settings.
pub(crate) fn switch(ui: &mut egui::Ui, on: &mut bool, text: &str) -> bool {
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        let (rect, resp) = ui.allocate_exact_size(vec2(26.0, 14.0), Sense::click());
        let k = ui.ctx().animate_bool_responsive(resp.id, *on);
        let bg = if *on { ACCENT } else { Color32::from_rgb(55, 62, 66) };
        ui.painter().rect_filled(rect, 7.0, bg);
        let x = egui::lerp(rect.min.x + 7.0..=rect.max.x - 7.0, k);
        ui.painter().circle_filled(pos2(x, rect.center().y), 5.2, Color32::WHITE);
        let l = ui.add(egui::Label::new(RichText::new(text).size(12.0).color(T_DEFAULT)).sense(Sense::click()));
        if resp.clicked() || l.clicked() {
            *on ^= true;
            return true;
        }
        false
    })
    .inner
}

pub(crate) fn color_row(ui: &mut egui::Ui, name: &str, c: &mut [u8; 4]) -> bool {
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        label(ui, name);
        let ch = ui.color_edit_button_srgba_unmultiplied(c).changed();
        ui.label(RichText::new(format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])).monospace().size(11.0).color(T_SUBDUED));
        if c[3] < 255 {
            ui.label(RichText::new(format!("{:.0}%", c[3] as f32 / 2.55)).size(11.0).color(T_SUBDUED));
        }
        ch
    })
    .inner
}

pub(crate) fn rgb_row(ui: &mut egui::Ui, name: &str, c: &mut [u8; 3]) -> bool {
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        label(ui, name);
        let ch = ui.color_edit_button_srgb(c).changed();
        ui.label(RichText::new(format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])).monospace().size(11.0).color(T_SUBDUED));
        ch
    })
    .inner
}

pub(crate) fn num(ui: &mut egui::Ui, name: &str, v: &mut f32, speed: f64) -> bool {
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        label(ui, name);
        ui.add_sized([86.0, 20.0], field(v, speed, "")).changed()
    })
    .inner
}

/// A collapsible inspector section with an icon and a small caps title.
fn section<R>(ui: &mut egui::Ui, icon: &str, title: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> Option<R> {
    section_ex(ui, icon, title, true, add)
}

/// As `section`, closed at first unless `open`.
fn section_ex<R>(ui: &mut egui::Ui, icon: &str, title: &str, open: bool, add: impl FnOnce(&mut egui::Ui) -> R) -> Option<R> {
    ui.add_space(2.0);
    let id = ui.make_persistent_id(("sec", title));
    let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, open);
    let open = state.is_open();
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::click());
    let p = ui.painter();
    p.rect_filled(rect, 3.0, if resp.hovered() { Color32::from_rgb(34, 40, 42) } else { Color32::from_rgb(28, 33, 35) });
    p.text(pos2(rect.min.x + 10.0, rect.center().y), egui::Align2::LEFT_CENTER, icon, egui::FontId::proportional(13.0), T_SUBDUED);
    p.text(pos2(rect.min.x + 30.0, rect.center().y), egui::Align2::LEFT_CENTER, title.to_uppercase(), egui::FontId::proportional(10.5), T_DEFAULT);
    p.text(pos2(rect.max.x - 10.0, rect.center().y), egui::Align2::RIGHT_CENTER, if open { ph::CARET_DOWN } else { ph::CARET_RIGHT }, egui::FontId::proportional(11.0), T_SUBDUED);
    if resp.clicked() {
        state.toggle(ui);
    }
    state.store(ui.ctx());
    if open {
        ui.add_space(4.0);
        let r = add(ui);
        ui.add_space(6.0);
        Some(r)
    } else {
        None
    }
}

pub fn inspector(app: &mut App, ctx: &egui::Context) {
    egui::SidePanel::right("inspector")
        .resizable(true)
        .default_width(300.0)
        .min_width(260.0)
        .frame(egui::Frame::new().fill(Color32::from_rgb(20, 24, 25)).inner_margin(egui::Margin::symmetric(8, 6)).stroke(Stroke::new(1.0f32, Color32::from_rgb(38, 43, 46))))
        .show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                // fields get a box here (buttons elsewhere stay flat)
                ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::from_rgb(34, 39, 42);
                ui.visuals_mut().widgets.inactive.bg_fill = Color32::from_rgb(34, 39, 42);
                // a layer picked on the stage takes over from a selected word
                let prev = ui.ctx().data(|d| d.get_temp::<Option<usize>>(egui::Id::new("insp_sel")));
                if app.selected.is_some() && prev != Some(app.selected) {
                    app.tl.word = None;
                }
                ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new("insp_sel"), app.selected));
                let word = crate::words_edit::inspector(app, ui);
                let changed = match app.selected {
                    _ if word => false,
                    // expressions shown in the rows see this layer's lt and dur
                    Some(i) if i < app.scene.layers.len() => {
                        let sc = cutout_core::plan::layer_scope(&app.scene, &app.scene.layers[i], 0, 1);
                        cutout_core::expr::with_scope(sc, || layer_inspector(app, ui, i))
                    }
                    _ => {
                        let sc = cutout_core::expr::Scope { scene_dur: app.scene.duration, dur: app.scene.duration, fps: app.scene.fps, ..cutout_core::expr::scope() };
                        cutout_core::expr::with_scope(sc, || scene_inspector(app, ui))
                    }
                };
                if changed {
                    app.edited();
                }
            });
        });
}

fn title_row(ui: &mut egui::Ui, icon: &str, col: Color32, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(icon).size(18.0).color(col));
        add(ui);
    });
    ui.add_space(4.0);
}

fn scene_inspector(app: &mut App, ui: &mut egui::Ui) -> bool {
    let before = fx_shape(&app.scene.post, 0);
    let ch = scene_inspector_inner(app, ui);
    if fx_shape(&app.scene.post, 0) != before {
        app.tl.sel.clear();
        app.tl.curve = None;
    }
    ch
}

fn scene_inspector_inner(app: &mut App, ui: &mut egui::Ui) -> bool {
    let t = app.t;
    let eps = app.frame_dt() * 0.5;
    let root = app.assets.root.clone();
    let s = &mut app.scene;
    let mut ch = false;
    title_row(ui, ph::FILM_SLATE, T_DEFAULT, |ui| {
        ui.label(RichText::new("Scene").size(15.0).color(Color32::WHITE));
    });
    section(ui, ph::FRAME_CORNERS, "Format", |ui| {
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            label(ui, "Canvas");
            let cur = SIZES.iter().find(|p| (p.2, p.3) == (s.width, s.height)).map_or("Custom size".to_string(), |p| format!("{}  {}", p.1, p.0));
            let mut to = None;
            egui::ComboBox::from_id_salt("canvas").width(170.0).height(320.0).selected_text(cur).show_ui(ui, |ui| {
                for (what, ratio, w, h) in SIZES {
                    if ui.selectable_label((s.width, s.height) == (w, h), format!("{ratio}  {what}   {w}×{h}")).clicked() {
                        to = Some((w, h));
                    }
                }
            });
            if let Some((w, h)) = to {
                cutout_core::cut::resize_canvas(s, &root, w, h);
                ch = true;
            }
        });
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            label(ui, "Size");
            let (mut w, mut h) = (s.width, s.height);
            let a = ui.add_sized([58.0, 20.0], egui::DragValue::new(&mut w).range(16..=8192).update_while_editing(false)).changed();
            ui.label(RichText::new("×").color(T_SUBDUED));
            let b = ui.add_sized([58.0, 20.0], egui::DragValue::new(&mut h).range(16..=8192).update_while_editing(false)).changed();
            if a || b {
                cutout_core::cut::resize_canvas(s, &root, w, h);
                ch = true;
            }
            // the first video's own shape
            let first = s.layers.iter().filter_map(|l| if let LayerKind::Baked(b) = &l.kind { Some(root.join(&b.path)) } else { None }).next();
            if let Some(f) = first {
                if ui.button("Match video").on_hover_text("The shape of the first video").clicked() {
                    if let Some(m) = cutout_core::probe::media(&f).ok().filter(|m| m.w > 0) {
                        let (w, h) = cutout_core::cut::canvas_for(m.w as f32, m.h as f32);
                        cutout_core::cut::resize_canvas(s, &root, w, h);
                        ch = true;
                    }
                }
            }
        });
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            label(ui, "Frame rate");
            egui::ComboBox::from_id_salt("fps").selected_text(format!("{} fps", s.fps)).show_ui(ui, |ui| {
                for f in [24.0, 25.0, 30.0, 50.0, 60.0] {
                    ch |= ui.selectable_value(&mut s.fps, f, format!("{f} fps")).changed();
                }
            });
        });
        let mut fit = s.fit_length;
        if switch(ui, &mut fit, "As long as the clips") {
            if fit {
                cutout_core::cut::follow_clips(s);
            } else {
                s.fit_length = false;
            }
            app.ripple = fit;
            ch = true;
        }
        if num(ui, "Duration", &mut s.duration, 0.05) {
            // set by hand
            s.fit_length = false;
            ch = true;
        }
        s.duration = s.duration.max(0.1);
        ch |= color_row(ui, "Background", &mut s.background);
    });
    section(ui, ph::VIDEO_CAMERA, "Camera", |ui| {
        ch |= row_f32(ui, "Zoom", &mut s.camera.zoom, t, eps, 0.002, 0.2..=8.0);
        let mut has_focus = s.camera.focus.is_some();
        if switch(ui, &mut has_focus, "Zoom toward a point") {
            s.camera.focus = has_focus.then(|| Track::constant([s.width as f32 / 2.0, s.height as f32 / 2.0]));
            ch = true;
        }
        if let Some(f) = &mut s.camera.focus {
            ch |= row_vec2(ui, "Focus", f, t, eps, 1.0);
        }
    });
    section(ui, ph::SPARKLE, "Effects", |ui| {
        ch |= num(ui, "Grain", &mut s.effects.grain, 0.01);
        ch |= num(ui, "Grain fps", &mut s.effects.grain_fps, 0.5);
        ch |= num(ui, "Vignette", &mut s.effects.vignette, 0.01);
    });
    section(ui, ph::MAGIC_WAND, "Post effects", |ui| {
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            ui.label(RichText::new("Run over the whole frame, after every layer").color(T_SUBDUED).size(11.0));
        });
        ch |= crate::fx_ui::effects_ui(ui, &mut s.post, t, eps, "post");
    });
    section(ui, ph::WAVEFORM, "Audio and words", |ui| {
        ch |= path_row(ui, ph::MUSIC_NOTES, "Audio", s.audio.as_ref().map(|a| a.path.clone()), &root, &["mp3", "wav", "m4a", "mp4", "aac"], |p| {
            s.audio = p.map(|path| scene::AudioRef { path, offset: 0.0 });
        });
        if let Some(a) = &mut s.audio {
            crate::cover::row(ui, &root, &a.path);
            ch |= num(ui, "Offset (s)", &mut a.offset, 0.01);
        }
        ch |= path_row(ui, ph::SUBTITLES, "Words", s.words.as_ref().map(|a| a.path.clone()), &root, &["json"], |p| {
            s.words = p.map(|path| scene::WordsRef { path, offset: 0.0 });
        });
        if let Some(w) = &mut s.words {
            ch |= num(ui, "Offset (s)", &mut w.offset, 0.01);
            if ui.button(format!("{}  Edit transcript…", ph::TEXT_ALIGN_LEFT)).on_hover_text("Fix caption words as plain text; or click a word on the Words row").clicked() {
                ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new("open_transcript"), true));
            }
        }
    });
    ch |= mix_sections(ui, s, &root, t, eps, &mut app.tl.sound);
    section(ui, ph::NOTE_PENCIL, "Notes", |ui| {
        ch |= ui.add(egui::TextEdit::multiline(&mut s.notes).desired_rows(4).desired_width(f32::INFINITY)).changed();
    });
    ch
}

pub(crate) fn path_row(ui: &mut egui::Ui, icon: &str, name: &str, cur: Option<String>, root: &std::path::Path, exts: &[&str], mut set: impl FnMut(Option<String>)) -> bool {
    let mut ch = false;
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        label(ui, name);
        let shown = cur.as_deref().map(|p| p.rsplit('/').next().unwrap_or(p).to_string()).unwrap_or("Choose…".into());
        let b = egui::Button::new(RichText::new(format!("{icon}  {shown}")).size(11.5)).truncate();
        if ui.add_sized([150.0, 20.0], b).on_hover_text(cur.clone().unwrap_or_default()).clicked() {
            if let Some(p) = rfd::FileDialog::new().add_filter(name, exts).set_directory(root).pick_file() {
                set(Some(p.strip_prefix(root).unwrap_or(&p).display().to_string()));
                ch = true;
            }
        }
        if cur.is_some() && ui.add(egui::Button::new(RichText::new(ph::X).size(11.0)).frame(false)).on_hover_text("Remove").clicked() {
            set(None);
            ch = true;
        }
    });
    ch
}

fn layer_inspector(app: &mut App, ui: &mut egui::Ui, i: usize) -> bool {
    if matches!(app.scene.layers[i].kind, LayerKind::Audio(_)) {
        return audio_inspector(app, ui, i);
    }
    let detached = cutout_core::link::detached_audio_of(&app.scene, i).map(|j| app.scene.layers[j].id.clone());
    let can_detach = cutout_core::link::can_detach(&app.scene, &app.assets.root, i).is_ok();
    let mut action: Option<&'static str> = None;
    let t = app.t;
    let eps = app.frame_dt() * 0.5;
    let fps = app.scene.fps;
    let dur = app.scene.duration;
    let fit = app.scene.fit_length;
    let lim = if fit { 36000.0 } else { dur };
    let mut new_len = None;
    let root = app.assets.root.clone();
    let taken: Vec<String> = app.scene.layers.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, l)| l.id.clone()).collect();
    let track = app.scene.track_of(i);
    let lsize = crate::fx_ui::layer_box(app, i);
    let parents = crate::fx_ui::parent_candidates(&app.scene, i);
    let mut reparent = None;
    let before = fx_shape(&app.scene.layers[i].effects, app.scene.layers[i].mask.len());
    let l = &mut app.scene.layers[i];
    let mut ch = false;
    let col = crate::timeline::type_color(l).gamma_multiply(1.8);
    title_row(ui, crate::timeline::type_icon(l), col, |ui| {
        let mut id = l.id.clone();
        if ui.add(egui::TextEdit::singleline(&mut id).desired_width(170.0).font(egui::FontId::proportional(14.0))).changed() && !id.is_empty() && !taken.contains(&id) {
            l.id = id;
            ch = true;
        }
        ui.label(RichText::new(format!("V{}", track + 1)).monospace().size(11.0).color(T_SUBDUED)).on_hover_text("Timeline track");
    });
    section(ui, ph::CLOCK, "Timing", |ui| {
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            label(ui, "In · Out");
            let mut tin = l.t_in;
            if ui.add_sized([62.0, 20.0], egui::DragValue::new(&mut tin).speed(1.0 / fps as f64).range(0.0..=lim).max_decimals(2).suffix(" s")).changed() {
                l.t_in = tin;
                ch = true;
            }
            let mut out = l.t_out.unwrap_or(dur);
            if ui.add_sized([62.0, 20.0], egui::DragValue::new(&mut out).speed(1.0 / fps as f64).range(l.t_in..=lim).max_decimals(2).suffix(" s")).changed() {
                l.t_out = if !fit && out >= dur - 1e-4 { None } else { Some(out) };
                ch = true;
            }
        });
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            label(ui, "Length");
            let mut len = l.end(dur) - l.t_in;
            if ui.add_sized([62.0, 20.0], egui::DragValue::new(&mut len).speed(1.0 / fps as f64).range(1.0 / fps..=lim).max_decimals(2).suffix(" s")).on_hover_text("How long the clip lasts: drag or type. It stops where the footage does").changed() {
                new_len = Some(len);
            }
        });
    });
    section(ui, ph::ARROWS_OUT_CARDINAL, "Transform", |ui| {
        if matches!(l.kind, LayerKind::Baked(_) | LayerKind::Image(_)) {
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                label(ui, "Frame");
                if ui.button("Show all").on_hover_text("The whole picture, centered").clicked() {
                    action = Some("fit");
                }
                if ui.button("Fill").on_hover_text("Fill the frame, cropping what sticks out").clicked() {
                    action = Some("fill");
                }
            });
        }
        let tr = &mut l.transform;
        ch |= row_vec2(ui, "Position", &mut tr.position, t, eps, 1.0);
        ch |= row_f32(ui, "Scale", &mut tr.scale, t, eps, 0.005, -20.0..=20.0);
        ch |= crate::shape_ui::stretch_row(ui, tr, t, eps);
        ch |= row_f32(ui, "Rotation", &mut tr.rotation, t, eps, 0.25, -3600.0..=3600.0);
        ch |= row_f32(ui, "Opacity", &mut tr.opacity, t, eps, 0.01, 0.0..=1.0);
        ch |= row_vec2(ui, "Anchor", &mut tr.anchor, t, eps, 0.005);
        ch |= row_f32(ui, "Z order", &mut tr.z, t, eps, 0.1, -100.0..=100.0);
        let turned = tr.yaw.keys.iter().chain(&tr.pitch.keys).any(|k| k.v != 0.0);
        egui::CollapsingHeader::new(RichText::new("3D").size(11.0).color(T_SUBDUED)).id_salt("3d").default_open(turned).show(ui, |ui| {
            ch |= row_f32(ui, "Yaw", &mut tr.yaw, t, eps, 0.25, -180.0..=180.0);
            ch |= row_f32(ui, "Pitch", &mut tr.pitch, t, eps, 0.25, -180.0..=180.0);
            ch |= num(ui, "Focal (px)", &mut l.perspective, 10.0);
            l.perspective = l.perspective.clamp(100.0, 100000.0);
            ch |= num(ui, "Edge shade", &mut l.edge_shade, 0.01);
            l.edge_shade = l.edge_shade.clamp(0.0, 1.0);
        });
    });
    let (icon, name) = match &l.kind {
        LayerKind::Image(_) => (ph::IMAGE, "Image"),
        LayerKind::Solid(_) => (ph::SQUARE, "Solid"),
        LayerKind::Text(_) => (ph::TEXT_T, "Text"),
        LayerKind::Baked(_) => (ph::FILM_STRIP, "Frames"),
        LayerKind::Shape(_) => (ph::BEZIER_CURVE, "Shape"),
        LayerKind::Captions(_) => (ph::SUBTITLES, "Captions"),
        LayerKind::Comp(_) => (ph::FILM_REEL, "Scene"),
        LayerKind::Adjustment(_) => (ph::SLIDERS_HORIZONTAL, "Adjustment"),
        LayerKind::Group(_) => (ph::FOLDER_SIMPLE, "Group"),
        LayerKind::Shader(_) => (ph::CODE, "Shader"),
        LayerKind::Audio(_) => (ph::WAVEFORM, "Audio"),
    };
    section(ui, icon, name, |ui| {
        ch |= content_inspector(ui, &mut l.kind, &root, t, eps);
    });
    section(ui, ph::PALETTE, "Color", |ui| {
        let mut on = l.grade.is_some();
        if switch(ui, &mut on, "Color grade") {
            l.grade = on.then(cutout_core::scene::Grade::default);
            ch = true;
        }
        if let Some(g) = &mut l.grade {
            ch |= row_f32(ui, "Brightness", &mut g.brightness, t, eps, 0.01, 0.0..=4.0);
            ch |= row_f32(ui, "Contrast", &mut g.contrast, t, eps, 0.01, 0.0..=4.0);
            ch |= row_f32(ui, "Saturation", &mut g.saturation, t, eps, 0.01, 0.0..=4.0);
            ch |= row_f32(ui, "Tint", &mut g.tint, t, eps, 0.01, 0.0..=1.0);
            ch |= rgb_row(ui, "Tint color", &mut g.tint_color);
            if l.sticker.is_some() {
                ch |= switch(ui, &mut l.grade_before_sticker, "Grade before the sticker outline");
            }
        }
    });
    section(ui, ph::STACK, "Look", |ui| {
        let mut st = l.sticker.is_some();
        if switch(ui, &mut st, "Sticker outline") {
            l.sticker = st.then(Sticker::default);
            ch = true;
        }
        if let Some(s) = &mut l.sticker {
            ch |= num(ui, "Width (px)", &mut s.width, 0.1);
            ch |= num(ui, "Rough", &mut s.rough, 0.1);
            ch |= rgb_row(ui, "Paper", &mut s.color);
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                label(ui, "Seed");
                ch |= ui.add_sized([86.0, 20.0], egui::DragValue::new(&mut s.seed)).changed();
            });
            s.width = s.width.clamp(0.0, 200.0);
            s.rough = s.rough.clamp(0.0, 60.0);
        }
        ui.add_space(4.0);
        let mut sh = l.shadow.is_some();
        if switch(ui, &mut sh, "Drop shadow") {
            l.shadow = sh.then(Shadow::default);
            ch = true;
        }
        if let Some(s) = &mut l.shadow {
            ch |= row_f32(ui, "Offset X", &mut s.dx, t, eps, 0.5, -2000.0..=2000.0);
            ch |= row_f32(ui, "Offset Y", &mut s.dy, t, eps, 0.5, -2000.0..=2000.0);
            ch |= row_f32(ui, "Opacity", &mut s.alpha, t, eps, 0.01, 0.0..=1.0);
            ch |= num(ui, "Blur", &mut s.blur, 0.1);
            ch |= rgb_row(ui, "Color", &mut s.color);
            s.blur = s.blur.clamp(0.0, 40.0);
        }
        ui.add_space(4.0);
        ch |= crate::shape_ui::blend_glow_ui(ui, l, t, eps);
        let mut nearest = l.sampling == cutout_core::fx::Sampling::Nearest;
        if switch(ui, &mut nearest, "Pixel art (nearest)") {
            l.sampling = if nearest { cutout_core::fx::Sampling::Nearest } else { cutout_core::fx::Sampling::Linear };
            ch = true;
        }
    });
    section(ui, ph::MAGIC_WAND, "Effects", |ui| {
        ch |= crate::fx_ui::effects_ui(ui, &mut l.effects, t, eps, "layer_fx");
    });
    section_ex(ui, ph::SELECTION, "Masks", !l.mask.is_empty() || l.matte.is_some(), |ui| {
        ch |= crate::fx_ui::masks_ui(ui, &mut l.mask, lsize, t, eps);
        ui.add_space(4.0);
        ch |= crate::fx_ui::matte_ui(ui, &mut l.matte, &taken);
    });
    section_ex(ui, ph::TREE_STRUCTURE, "Parent and copies", l.parent.is_some() || l.repeat.is_some(), |ui| {
        reparent = crate::fx_ui::parent_ui(ui, l.parent.as_deref(), &parents);
        if l.parent.as_ref().map_or(false, |p| !parents.contains(p)) {
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                ui.label(RichText::new(format!("{}  no layer \"{}\"", ph::WARNING, l.parent.as_deref().unwrap_or(""))).color(Color32::from_rgb(220, 90, 80)).size(11.0));
            });
        }
        ui.add_space(4.0);
        ch |= crate::fx_ui::repeat_ui(ui, &mut l.repeat, t, eps);
    });
    if let LayerKind::Baked(_) = &l.kind {
        section(ui, ph::SPEAKER_HIGH, "Sound", |ui| {
            let mut on = l.audio.is_some();
            if switch(ui, &mut on, "Play the clip's audio") {
                l.audio = on.then(cutout_core::mix::LayerAudio::default);
                ch = true;
            }
            if let Some(a) = &mut l.audio {
                ch |= switch(ui, &mut a.mute, "Mute clip audio");
            }
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                match &detached {
                    Some(id) => {
                        ui.label(RichText::new(format!("{}  in {id}", ph::LINK)).color(T_SUBDUED).size(11.0)).on_hover_text("The sound plays from its detached audio layer");
                        if ui.button("Reattach audio").clicked() {
                            action = Some("reattach");
                        }
                    }
                    None => {
                        if ui.add_enabled(can_detach, egui::Button::new(format!("{}  Detach audio  ⌥⌘D", ph::ARROWS_SPLIT))).on_hover_text("Put the clip's sound on its own linked audio layer (same source and cuts)").clicked() {
                            action = Some("detach");
                        }
                    }
                }
            });
            if let Some(a) = &mut l.audio {
                ch |= num(ui, "Gain (dB)", &mut a.gain_db, 0.1);
                let (mut fi, mut fo) = a.fades();
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    label(ui, "Cut fade in · out");
                    let i = ui.add_sized([62.0, 20.0], egui::DragValue::new(&mut fi).speed(0.001).range(0.0..=1.0).max_decimals(3).suffix(" s")).changed();
                    let o = ui.add_sized([62.0, 20.0], egui::DragValue::new(&mut fo).speed(0.001).range(0.0..=1.0).max_decimals(3).suffix(" s")).changed();
                    if i || o {
                        // one number while they match (the `fade` field), two once they differ
                        if fi == fo {
                            (a.fade, a.fade_in, a.fade_out) = (fi, None, None);
                        } else {
                            (a.fade_in, a.fade_out) = (Some(fi), Some(fo));
                        }
                        ch = true;
                    }
                });
            }
        });
    }
    section(ui, ph::WAVE_SINE, "Motion", |ui| {
        let mut del = None;
        for (k, w) in l.wobble.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                egui::ComboBox::from_id_salt(("wob", k)).width(LABEL_W - 8.0).selected_text(format!("{:?}", w.prop).to_lowercase()).show_ui(ui, |ui| {
                    for p in [Prop::X, Prop::Y, Prop::Rotation, Prop::Scale, Prop::Opacity] {
                        ch |= ui.selectable_value(&mut w.prop, p, format!("{p:?}").to_lowercase()).changed();
                    }
                });
                ch |= ui.add_sized([62.0, 20.0], field(&mut w.amp, 0.05, "±")).on_hover_text("Amplitude").changed();
                ch |= ui.add_sized([62.0, 20.0], egui::DragValue::new(&mut w.hz).speed(0.005).max_decimals(3).suffix(" Hz")).changed();
                if ui.add(egui::Button::new(RichText::new(ph::X).size(11.0)).frame(false)).clicked() {
                    del = Some(k);
                }
            });
        }
        if let Some(k) = del {
            l.wobble.remove(k);
            ch = true;
        }
        let mut del = None;
        for (k, s) in l.shake.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                label(ui, "Shake");
                ch |= ui.add_sized([62.0, 20.0], egui::DragValue::new(&mut s.t).speed(1.0 / fps as f64).max_decimals(2).suffix(" s")).on_hover_text("When").changed();
                ch |= ui.add_sized([50.0, 20.0], egui::DragValue::new(&mut s.amp).speed(0.2).max_decimals(0).suffix(" px")).changed();
                ch |= ui.add_sized([50.0, 20.0], egui::DragValue::new(&mut s.dur).speed(0.01).max_decimals(2).suffix(" s")).on_hover_text("Length").changed();
                if ui.add(egui::Button::new(RichText::new(ph::X).size(11.0)).frame(false)).clicked() {
                    del = Some(k);
                }
            });
        }
        if let Some(k) = del {
            l.shake.remove(k);
            ch = true;
        }
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            if ui.button(format!("{}  Idle wobble", ph::PLUS)).on_hover_text("A gentle sine bob/sway on top of the keys").clicked() {
                l.wobble.push(Wobble { prop: Prop::Y, amp: 4.0, hz: 0.27, phase: 0.0 });
                ch = true;
            }
            if ui.button(format!("{}  Shake here", ph::PLUS)).on_hover_text("A decaying jolt at the playhead (impacts)").clicked() {
                l.shake.push(scene::Shake::kick(t, 14.0, 0.3));
                ch = true;
            }
        });
    });
    if let Some(p) = reparent {
        crate::fx_ui::reparent(&mut app.scene, i, p, t);
        ch = true;
    }
    if let Some(len) = new_len {
        set_length(app, i, len);
    }
    if let Some(a) = action {
        if ch {
            app.edited();
        }
        layer_action(app, i, a);
        return false;
    }
    if fx_shape(&app.scene.layers[i].effects, app.scene.layers[i].mask.len()) != before {
        // effect and mask rows are by index: selected keys may point elsewhere now
        app.tl.sel.clear();
        app.tl.curve = None;
    }
    ch
}

/// The effect kinds in order and the mask count (what the timeline's effect
/// and mask rows are numbered by).
fn fx_shape(fx: &[cutout_core::fx::Effect], masks: usize) -> (Vec<String>, usize) {
    (fx.iter().map(|e| e.kind.clone()).collect(), masks)
}

fn content_inspector(ui: &mut egui::Ui, kind: &mut LayerKind, root: &std::path::Path, t: f32, eps: f32) -> bool {
    let mut ch = false;
    match kind {
        LayerKind::Image(s) => {
            let mut p = Some(s.path.clone());
            ch |= path_row(ui, ph::IMAGE, "File", p.clone(), root, &["png", "jpg", "jpeg"], |np| p = np);
            if let Some(np) = p {
                s.path = np;
            }
            ch |= switch(ui, &mut s.flip_x, "Flip horizontally");
            let mut has_crop = s.crop.is_some();
            if switch(ui, &mut has_crop, "Crop") {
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
            ch |= marks_ui(ui, &mut s.marks, t, eps);
        }
        LayerKind::Solid(s) => {
            if s.fill.as_ref().map_or(true, |f| f.is_color()) {
                ch |= color_row(ui, "Color", &mut s.color);
            }
            ch |= crate::shape_ui::gradient_ui(ui, &mut s.fill, s.size, s.color);
            ch |= num(ui, "Width", &mut s.size[0], 1.0);
            ch |= num(ui, "Height", &mut s.size[1], 1.0);
            ch |= num(ui, "Corner radius", &mut s.radius, 0.5);
        }
        LayerKind::Text(s) => {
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
                ui.add_space(24.0);
                label(ui, "Font");
                egui::ComboBox::from_id_salt("font").selected_text(s.font.clone()).show_ui(ui, |ui| {
                    ch |= ui.selectable_value(&mut s.font, "serif".to_string(), "serif (Instrument Serif)").changed();
                    ch |= ui.selectable_value(&mut s.font, "mono".to_string(), "mono (Latin Modern Mono)").changed();
                    ch |= ui.selectable_value(&mut s.font, "sans".to_string(), "sans (the system's)").changed();
                });
            });
            ch |= row_f32(ui, "Size", &mut s.size, t, eps, 0.5, 4.0..=600.0);
            ch |= num(ui, "Line height", &mut s.line_height, 0.01);
            ch |= color_row(ui, "Color", &mut s.color);
            let mut has_box = s.bx.is_some();
            if switch(ui, &mut has_box, "Box") {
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
                    ui.spacing_mut().indent = 10.0;
                    ch |= color_row(ui, "Fill", &mut b.fill);
                    let mut has_ol = b.outline.is_some();
                    if switch(ui, &mut has_ol, "Outline") {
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
                    ch |= switch(ui, &mut b.torn, "Torn paper edges");
                });
            }
            let mut counter = s.value.is_some();
            if switch(ui, &mut counter, "Counter ({value} in the text)") {
                s.value = counter.then(|| Track::constant(0.0));
                ch = true;
            }
            if let Some(v) = &mut s.value {
                ch |= row_f32(ui, "Value", v, t, eps, 1.0, -1e9..=1e9);
            }
            ch |= crate::captions_ui::text_extras(ui, s, t, eps);
        }
        LayerKind::Captions(c) => {
            ch |= crate::captions_ui::captions_inspector(ui, c, root, t);
        }
        LayerKind::Shape(s) => ch |= crate::shape_ui::shape_inspector(ui, s, t, eps),
        LayerKind::Baked(s) => {
            ui.label(RichText::new(&s.path).weak());
            ch |= num(ui, "Frame rate", &mut s.fps, 0.1);
            ch |= num(ui, "Start (s)", &mut s.start, 0.01);
            ch |= num(ui, "Speed", &mut s.speed, 0.01);
            s.speed = s.speed.clamp(0.01, 100.0);
            ch |= switch(ui, &mut s.looped, "Loop");
            ch |= edge_row(ui, &mut s.edge);
            let mut has_hold = s.hold.is_some();
            if switch(ui, &mut has_hold, "Hold the picture inside") {
                s.hold = has_hold.then_some([s.start, s.start + 1.0]);
                ch = true;
            }
            if let Some(h) = &mut s.hold {
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    label(ui, "From · to");
                    ch |= ui.add_sized([62.0, 20.0], egui::DragValue::new(&mut h[0]).speed(0.01).max_decimals(3).suffix(" s")).changed();
                    ch |= ui.add_sized([62.0, 20.0], egui::DragValue::new(&mut h[1]).speed(0.01).max_decimals(3).suffix(" s")).changed();
                });
            }
            ch |= clips_ui(ui, &mut s.clips);
            if let Some(g) = &s.generator {
                ui.label(RichText::new(format!("generator: {g}")).weak().small());
            }
        }
        LayerKind::Comp(s) => {
            let mut p = Some(s.path.clone());
            ch |= path_row(ui, ph::FILM_REEL, "Scene", p.clone(), root, &["json"], |np| p = np);
            if let Some(np) = p {
                s.path = np;
            }
            ch |= num(ui, "Start (s)", &mut s.start, 0.01);
            ch |= row_f32(ui, "Speed", &mut s.speed, t, eps, 0.01, 0.0..=100.0);
            ch |= switch(ui, &mut s.looped, "Loop");
            ch |= edge_row(ui, &mut s.edge);
            if ui.button(format!("{}  Open this scene", ph::ARROW_SQUARE_OUT)).on_hover_text("Edit the nested scene (or double-click the clip)").clicked() {
                ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new("open_comp"), true));
            }
            ch |= crate::fx_ui::comp_params_ui(ui, s, root, t, eps);
        }
        LayerKind::Adjustment(_) => {
            ui.label(RichText::new("Runs its effects over everything below it.").weak());
        }
        LayerKind::Group(g) => {
            ch |= crate::shape_ui::v2(ui, "Size", &mut g.size);
            ch |= switch(ui, &mut g.unit, "Draw children as one picture");
        }
        // edited in `audio_inspector`
        LayerKind::Audio(_) => {}
        LayerKind::Shader(s) => {
            ch |= crate::shape_ui::v2(ui, "Size", &mut s.size);
            ui.label(RichText::new("WGSL: fn shade(uv, px) -> vec4<f32>").weak());
            ch |= ui.add(egui::TextEdit::multiline(&mut s.code).code_editor().desired_rows(8).desired_width(f32::INFINITY)).changed();
            let src = cutout_core::shader::source(&s.code, |p| root.join(p));
            match src.map_err(|e| format!("{e:#}")).and_then(|c| cutout_core::shader::check(&c)) {
                Ok(()) => {}
                Err(e) => {
                    ui.label(RichText::new(e).color(egui::Color32::from_rgb(220, 90, 80)).monospace().size(11.0));
                }
            }
            for (i, p) in s.params.iter_mut().enumerate() {
                ch |= row_f32(ui, &format!("param({i})"), p, t, eps, 0.01, -1e6..=1e6);
            }
        }
    }
    ch
}

fn edge_row(ui: &mut egui::Ui, e: &mut cutout_core::media::Edge) -> bool {
    use cutout_core::media::Edge;
    let mut ch = false;
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        label(ui, "Past edges");
        let name = |e: Edge| match e {
            Edge::Transparent => "transparent",
            Edge::Clamp => "smear the border",
            Edge::Reflect => "mirror",
        };
        egui::ComboBox::from_id_salt("edge").selected_text(name(*e)).show_ui(ui, |ui| {
            for v in [Edge::Transparent, Edge::Clamp, Edge::Reflect] {
                ch |= ui.selectable_value(e, v, name(v)).changed();
            }
        })
        .response
        .on_hover_text("What shows when a zoom or drop exposes the canvas behind the frame");
    });
    ch
}

/// An audio layer: file, bus, level (keyframeable), fades, timing, link.
fn audio_inspector(app: &mut App, ui: &mut egui::Ui, i: usize) -> bool {
    let t = app.t;
    let eps = app.frame_dt() * 0.5;
    let fps = app.scene.fps;
    let dur = app.scene.duration;
    let fit = app.scene.fit_length;
    let lim = if fit { 36000.0 } else { dur };
    let mut new_len = None;
    let root = app.assets.root.clone();
    let taken: Vec<String> = app.scene.layers.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, l)| l.id.clone()).collect();
    let track = app.scene.track_of(i);
    let partners: Vec<String> = cutout_core::link::partners(&app.scene, i).into_iter().map(|j| app.scene.layers[j].id.clone()).collect();
    let from_video = cutout_core::link::video_of(&app.scene, i).map(|j| app.scene.layers[j].id.clone());
    let mut action: Option<&'static str> = None;
    let l = &mut app.scene.layers[i];
    let mut ch = false;
    let col = crate::timeline::type_color(l).gamma_multiply(1.8);
    title_row(ui, crate::timeline::type_icon(l), col, |ui| {
        let mut id = l.id.clone();
        if ui.add(egui::TextEdit::singleline(&mut id).desired_width(170.0).font(egui::FontId::proportional(14.0))).changed() && !id.is_empty() && !taken.contains(&id) {
            l.id = id;
            ch = true;
        }
        ui.label(RichText::new(format!("V{}", track + 1)).monospace().size(11.0).color(T_SUBDUED)).on_hover_text("Timeline track");
    });
    section(ui, ph::CLOCK, "Timing", |ui| {
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            label(ui, "In · Out");
            let mut tin = l.t_in;
            if ui.add_sized([62.0, 20.0], egui::DragValue::new(&mut tin).speed(1.0 / fps as f64).range(0.0..=lim).max_decimals(2).suffix(" s")).changed() {
                l.t_in = tin;
                ch = true;
            }
            let mut out = l.t_out.unwrap_or(dur);
            if ui.add_sized([62.0, 20.0], egui::DragValue::new(&mut out).speed(1.0 / fps as f64).range(l.t_in..=lim).max_decimals(2).suffix(" s")).changed() {
                l.t_out = if !fit && out >= dur - 1e-4 { None } else { Some(out) };
                ch = true;
            }
        });
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            label(ui, "Length");
            let mut len = l.end(dur) - l.t_in;
            if ui.add_sized([62.0, 20.0], egui::DragValue::new(&mut len).speed(1.0 / fps as f64).range(1.0 / fps..=lim).max_decimals(2).suffix(" s")).on_hover_text("How long the clip lasts: drag or type. It stops where the footage does").changed() {
                new_len = Some(len);
            }
        });
    });
    let mut muted = l.hidden;
    let LayerKind::Audio(a) = &mut l.kind else { return false };
    section(ui, ph::WAVEFORM, "Audio", |ui| {
        let mut p = Some(a.path.clone());
        ch |= path_row(ui, ph::MUSIC_NOTES, "File", p.clone(), &root, &["wav", "mp3", "m4a", "aac", "flac", "ogg", "mp4", "mov"], |np| p = np);
        if let Some(np) = p {
            a.path = np;
        }
        ch |= switch(ui, &mut muted, "Mute");
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            label(ui, "Bus");
            egui::ComboBox::from_id_salt("bus").selected_text(a.bus.label()).show_ui(ui, |ui| {
                for b in cutout_core::mix::Bus::ALL {
                    ch |= ui.selectable_value(&mut a.bus, b, b.label()).changed();
                }
            })
            .response
            .on_hover_text("Voice: levelled with the take and ducks the music. Sound effects: with the sounds. Music: next to the bed, ducked with it");
        });
        ch |= row_f32(ui, "Gain (dB)", &mut a.gain_db, t, eps, 0.1, -80.0..=24.0);
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            label(ui, "Fade in · out");
            ch |= ui.add_sized([62.0, 20.0], egui::DragValue::new(&mut a.fade_in).speed(0.01).range(0.0..=60.0).max_decimals(2).suffix(" s")).on_hover_text("From the clip's start").changed();
            ch |= ui.add_sized([62.0, 20.0], egui::DragValue::new(&mut a.fade_out).speed(0.01).range(0.0..=60.0).max_decimals(2).suffix(" s")).on_hover_text("To the clip's end").changed();
        });
        let (mut fi, mut fo) = a.cut_fade.fades();
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            label(ui, "Cut fade in · out");
            let i = ui.add_sized([62.0, 20.0], egui::DragValue::new(&mut fi).speed(0.001).range(0.0..=1.0).max_decimals(3).suffix(" s")).changed();
            let o = ui.add_sized([62.0, 20.0], egui::DragValue::new(&mut fo).speed(0.001).range(0.0..=1.0).max_decimals(3).suffix(" s")).changed();
            if i || o {
                a.cut_fade = cutout_core::mix::CutFade::from_fades(fi, fo);
                ch = true;
            }
        });
        ch |= num(ui, "Start (s)", &mut a.start, 0.01);
        ch |= num(ui, "Speed", &mut a.speed, 0.01);
        a.speed = a.speed.clamp(0.01, 100.0);
        ch |= switch(ui, &mut a.looped, "Loop");
        ch |= clips_ui(ui, &mut a.clips);
    });
    section(ui, ph::LINK, "Link", |ui| {
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            if partners.is_empty() {
                ui.label(RichText::new("Not linked: moves on its own").color(T_SUBDUED).size(11.0));
            } else {
                ui.label(RichText::new(format!("Moves with {}", partners.join(", "))).color(T_SUBDUED).size(11.0));
                if ui.button(format!("{}  Unlink  ⌘L", ph::LINK_BREAK)).clicked() {
                    action = Some("link");
                }
            }
        });
        if from_video.is_some() {
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                if ui.button("Reattach to the video").on_hover_text("Fold this sound back into its video clip").clicked() {
                    action = Some("reattach");
                }
            });
        }
    });
    if muted != app.scene.layers[i].hidden {
        app.scene.layers[i].hidden = muted;
        ch = true;
    }
    if let Some(len) = new_len {
        set_length(app, i, len);
    }
    if let Some(a) = action {
        if ch {
            app.edited();
        }
        layer_action(app, i, a);
        return false;
    }
    ch
}

/// The pieces of the source a cut take plays, back to back.
fn clips_ui(ui: &mut egui::Ui, clips: &mut Vec<cutout_core::media::Clip>) -> bool {
    let mut ch = false;
    let mut del = None;
    if !clips.is_empty() {
        let total: f64 = clips.iter().map(|c| c.len()).sum();
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            ui.label(RichText::new(format!("{} pieces of the source, {total:.2} s", clips.len())).color(T_SUBDUED).size(11.0));
        });
    }
    egui::ScrollArea::vertical().id_salt("clips").max_height(180.0).show(ui, |ui| {
        for (k, c) in clips.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                ui.label(RichText::new(format!("{:>2}", k + 1)).monospace().size(10.5).color(T_SUBDUED));
                ch |= ui.add_sized([62.0, 20.0], egui::DragValue::new(&mut c.s).speed(0.01).max_decimals(3).suffix(" s")).on_hover_text("Source in").changed();
                ch |= ui.add_sized([62.0, 20.0], egui::DragValue::new(&mut c.e).speed(0.01).max_decimals(3).suffix(" s")).on_hover_text("Source out").changed();
                if c.hold.is_some() {
                    ui.label(RichText::new(ph::PAUSE).size(11.0).color(T_SUBDUED)).on_hover_text("The picture holds inside this piece");
                }
                if ui.add(egui::Button::new(RichText::new(ph::X).size(11.0)).frame(false)).on_hover_text("Remove this piece").clicked() {
                    del = Some(k);
                }
            });
            c.e = c.e.max(c.s);
        }
    });
    if let Some(k) = del {
        clips.remove(k);
        ch = true;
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

/// Highlighter marks on an image: each sweeps its line boxes (source px) left
/// to right as its progress goes 0 → 1. Boxes can also be dragged out on the
/// stage with the Mark tool.
fn marks_ui(ui: &mut egui::Ui, marks: &mut Vec<cutout_core::marks::Mark>, t: f32, eps: f32) -> bool {
    let mut ch = false;
    let mut del_mark = None;
    for (n, m) in marks.iter_mut().enumerate() {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            ui.label(RichText::new(format!("{}  Highlight {}", ph::HIGHLIGHTER, n + 1)).size(12.0).color(T_DEFAULT));
            if ui.add(egui::Button::new(RichText::new(ph::X).size(11.0)).frame(false)).on_hover_text("Remove this highlight").clicked() {
                del_mark = Some(n);
            }
        });
        ch |= row_f32(ui, "Progress", &mut m.progress, t, eps, 0.01, 0.0..=1.0);
        ch |= rgb_row(ui, "Color", &mut m.color);
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            label(ui, "Seed");
            ch |= ui.add_sized([86.0, 20.0], egui::DragValue::new(&mut m.seed)).changed();
        });
        let mut del = None;
        for (k, b) in m.boxes.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                ui.add_space(24.0);
                for (v, p) in b.iter_mut().zip(["x ", "y ", "w ", "h "]) {
                    ch |= ui.add_sized([48.0, 20.0], egui::DragValue::new(v).prefix(p).speed(1.0).max_decimals(1)).changed();
                }
                if ui.add(egui::Button::new(RichText::new(ph::X).size(11.0)).frame(false)).on_hover_text("Remove this box").clicked() {
                    del = Some(k);
                }
            });
        }
        if let Some(k) = del {
            m.boxes.remove(k);
            ch = true;
        }
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            if ui.button(format!("{}  Box", ph::PLUS)).on_hover_text("A line box below the last one").clicked() {
                let nb = m.boxes.last().map_or([0.0, 0.0, 400.0, 50.0], |b| [b[0], b[1] + b[3], b[2], b[3]]);
                m.boxes.push(nb);
                ch = true;
            }
        });
    }
    if let Some(n) = del_mark {
        marks.remove(n);
        ch = true;
    }
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        if ui.button(format!("{}  Highlight", ph::PLUS)).on_hover_text("Highlighter over line boxes (draw them on the stage with the Mark tool, M)").clicked() {
            marks.push(cutout_core::marks::Mark::new(vec![]));
            ch = true;
        }
    });
    ch
}

/// Scene inspector sections for the mixer: music, voice, sounds, master.
/// Any of these switches playback and export to the full mix.
fn mix_sections(ui: &mut egui::Ui, s: &mut cutout_core::Scene, root: &std::path::Path, t: f32, eps: f32, sel: &mut Option<usize>) -> bool {
    use cutout_core::mix::{Bed, Duck, DuckKey, FadeCurve, Limiter, LimiterMode, Loudnorm, Master, Music, Norm, Sound, Swell, VoBus, VoNorm};
    let mut ch = false;
    let dur = s.duration;
    fn secs(v: &mut f32, speed: f64) -> egui::DragValue<'_> {
        egui::DragValue::new(v).speed(speed).max_decimals(3).suffix(" s")
    }
    section(ui, ph::MUSIC_NOTES, "Music", |ui| {
        ch |= path_row(ui, ph::MUSIC_NOTES, "Track", s.music.as_ref().map(|m| m.path.clone()), root, &["mp3", "wav", "m4a", "aac", "flac", "ogg"], |p| {
            s.music = p.map(|path| Music {
                path,
                offset: 0.0,
                speed: 1.0,
                gain_db: Track::constant(0.0),
                fade_in: 0.06,
                fade_out: 1.65,
                curve: FadeCurve::Cosine,
                swell: None,
                duck: Some(Duck::default()),
                stereo: Default::default(),
                looped: true,
            });
        });
        let Some(m) = &mut s.music else { return };
        crate::cover::row(ui, root, &m.path);
        ch |= num(ui, "Offset (s)", &mut m.offset, 0.01);
        ch |= num(ui, "Speed", &mut m.speed, 0.0005);
        m.speed = m.speed.clamp(0.25, 4.0);
        ch |= row_f32(ui, "Level (dB)", &mut m.gain_db, t, eps, 0.1, -60.0..=24.0);
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            label(ui, "Fade in · out");
            ch |= ui.add_sized([62.0, 20.0], secs(&mut m.fade_in, 0.01)).changed();
            ch |= ui.add_sized([62.0, 20.0], secs(&mut m.fade_out, 0.01)).changed();
            m.fade_in = m.fade_in.max(0.0);
            m.fade_out = m.fade_out.max(0.0);
        });
        let mut lin = m.curve == FadeCurve::Linear;
        if switch(ui, &mut lin, "Linear fade-out (else cosine)") {
            m.curve = if lin { FadeCurve::Linear } else { FadeCurve::Cosine };
            ch = true;
        }
        ch |= switch(ui, &mut m.looped, "Loop if the track runs out");
        let mut dk = m.duck.is_some();
        if switch(ui, &mut dk, "Duck under the voice") {
            m.duck = dk.then(Duck::default);
            ch = true;
        }
        if let Some(d) = &mut m.duck {
            ch |= num(ui, "Duck depth (dB)", &mut d.depth_db, 0.05);
            let mut cal = d.snr_db.is_some();
            if switch(ui, &mut cal, "Set level from the voice") {
                d.snr_db = cal.then_some(12.4);
                ch = true;
            }
            if let Some(v) = &mut d.snr_db {
                ch |= num(ui, "Speech over music", v, 0.05);
            }
            ch |= num(ui, "Pocket depth", &mut d.pocket_depth, 0.01);
            d.pocket_depth = d.pocket_depth.clamp(0.0, 1.0);
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                label(ui, "Attack · release");
                ch |= ui.add_sized([62.0, 20.0], secs(&mut d.attack, 0.002)).changed();
                ch |= ui.add_sized([62.0, 20.0], secs(&mut d.release, 0.005)).changed();
            });
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                label(ui, "Listens to");
                egui::ComboBox::from_id_salt("duck_key").width(86.0).selected_text(if d.key == DuckKey::Vo { "voice" } else { "voice + SFX" }).show_ui(ui, |ui| {
                    ch |= ui.selectable_value(&mut d.key, DuckKey::VoSfx, "voice + SFX").changed();
                    ch |= ui.selectable_value(&mut d.key, DuckKey::Vo, "voice").changed();
                });
            });
            ch |= switch(ui, &mut d.bandpass, "Speech band only (130-4200 Hz)");
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                label(ui, "Threshold · range");
                ch |= ui.add_sized([62.0, 20.0], egui::DragValue::new(&mut d.threshold_db).speed(0.1).range(-80.0..=0.0).max_decimals(1).suffix(" dB")).on_hover_text("Key level where the duck starts").changed();
                ch |= ui.add_sized([62.0, 20.0], egui::DragValue::new(&mut d.range_db).speed(0.1).range(0.1..=60.0).max_decimals(1).suffix(" dB")).on_hover_text("How far above it the duck is full").changed();
            });
            let mut del = None;
            for (k, b) in d.pocket.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    label(ui, if k == 0 { "Pocket EQ" } else { "" });
                    ch |= ui.add_sized([56.0, 20.0], egui::DragValue::new(&mut b[0]).speed(5.0).range(20.0..=20000.0).max_decimals(0).suffix(" Hz")).changed();
                    ch |= ui.add_sized([50.0, 20.0], egui::DragValue::new(&mut b[1]).speed(0.05).range(-24.0..=12.0).max_decimals(1).suffix(" dB")).changed();
                    ch |= ui.add_sized([40.0, 20.0], egui::DragValue::new(&mut b[2]).speed(0.01).range(0.1..=10.0).max_decimals(2).prefix("Q ")).changed();
                    if ui.add(egui::Button::new(RichText::new(ph::X).size(11.0)).frame(false)).clicked() {
                        del = Some(k);
                    }
                });
            }
            if let Some(k) = del {
                d.pocket.remove(k);
                ch = true;
            }
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                if ui.button(format!("{}  EQ band", ph::PLUS)).clicked() {
                    d.pocket.push([1400.0, -3.0, 0.9]);
                    ch = true;
                }
                let spans = if d.spans.is_empty() { "ducks everywhere".to_string() } else { format!("{} spoken spans", d.spans.len()) };
                ui.label(RichText::new(spans).size(11.0).color(T_SUBDUED)).on_hover_text("duck.spans in the scene JSON: only these stretches duck the music");
            });
        }
        let mut sw = m.swell.is_some();
        if switch(ui, &mut sw, "Outro swell") {
            m.swell = sw.then(|| Swell { t: (dur - 1.65).max(0.0), ramp: 0.8, target_db: -15.3 });
            ch = true;
        }
        if let Some(w) = &mut m.swell {
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                label(ui, "From · ramp");
                ch |= ui.add_sized([62.0, 20.0], secs(&mut w.t, 0.01)).changed();
                ch |= ui.add_sized([62.0, 20.0], secs(&mut w.ramp, 0.01)).changed();
            });
            ch |= num(ui, "Up to (dBFS)", &mut w.target_db, 0.1);
        }
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            label(ui, "Stereo");
            ch |= ui.add_sized([62.0, 20.0], egui::DragValue::new(&mut m.stereo.width).speed(0.01).range(0.0..=3.0).max_decimals(2).prefix("× ")).on_hover_text("Width of the track's own stereo above the split").changed();
            ch |= ui.add_sized([62.0, 20.0], egui::DragValue::new(&mut m.stereo.haas_ms).speed(0.1).range(0.0..=40.0).max_decimals(1).suffix(" ms")).on_hover_text("Haas delay").changed();
        });
    });
    section(ui, ph::MICROPHONE, "Voice", |ui| {
        let mut on = s.vo.is_some();
        if switch(ui, &mut on, "Clean up the voice (audio + clip audio)") {
            s.vo = on.then(VoBus::default);
            ch = true;
        }
        if let Some(v) = &mut s.vo {
            ch |= num(ui, "High-pass (Hz)", &mut v.highpass, 1.0);
            v.highpass = v.highpass.clamp(0.0, 1000.0);
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                label(ui, "Level");
                let mode = match &v.normalize {
                    None => 0,
                    Some(VoNorm { lufs: Some(_), .. }) => 2,
                    Some(_) => 1,
                };
                let mut m = mode;
                egui::ComboBox::from_id_salt("vo_norm").width(86.0).selected_text(["as recorded", "RMS", "LUFS"][mode]).show_ui(ui, |ui| {
                    for (k, n) in ["as recorded", "RMS", "LUFS"].iter().enumerate() {
                        ui.selectable_value(&mut m, k, *n);
                    }
                });
                if m != mode {
                    v.normalize = match m {
                        1 => Some(VoNorm { rms_db: Some(-18.0), lufs: None, loudnorm: v.normalize.as_ref().and_then(|n| n.loudnorm.clone()) }),
                        2 => Some(VoNorm { rms_db: None, lufs: Some(-14.0), loudnorm: v.normalize.as_ref().and_then(|n| n.loudnorm.clone()) }),
                        _ => v.normalize.as_ref().and_then(|n| n.loudnorm.clone()).map(|ln| VoNorm { rms_db: None, lufs: None, loudnorm: Some(ln) }),
                    };
                    ch = true;
                }
                if let Some(n) = &mut v.normalize {
                    if let Some(x) = n.lufs.as_mut().or(n.rms_db.as_mut()) {
                        ch |= ui.add_sized([62.0, 20.0], egui::DragValue::new(x).speed(0.1).range(-60.0..=0.0).max_decimals(1)).changed();
                    }
                }
            });
            let mut ride = v.normalize.as_ref().is_some_and(|n| n.loudnorm.is_some());
            if switch(ui, &mut ride, "Ride the level (ffmpeg loudnorm)") {
                let n = v.normalize.get_or_insert(VoNorm { rms_db: None, lufs: None, loudnorm: None });
                n.loudnorm = ride.then(Loudnorm::default);
                ch = true;
            }
            if let Some(ln) = v.normalize.as_mut().and_then(|n| n.loudnorm.as_mut()) {
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    label(ui, "LUFS · TP · LRA");
                    ch |= ui.add_sized([50.0, 20.0], egui::DragValue::new(&mut ln.i).speed(0.1).range(-70.0..=-5.0).max_decimals(1)).on_hover_text("Integrated loudness target").changed();
                    ch |= ui.add_sized([50.0, 20.0], egui::DragValue::new(&mut ln.tp).speed(0.05).range(-9.0..=0.0).max_decimals(1)).on_hover_text("True-peak ceiling, dBTP").changed();
                    ch |= ui.add_sized([44.0, 20.0], egui::DragValue::new(&mut ln.lra).speed(0.1).range(1.0..=50.0).max_decimals(1)).on_hover_text("Loudness range").changed();
                });
                ch |= switch(ui, &mut ln.sfx, "Sound effects through it too");
            }
        }
    });
    section(ui, ph::LIGHTNING, "Sounds", |ui| {
        let mut del = None;
        for (k, snd) in s.sounds.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                let name = snd.path.rsplit('/').next().unwrap_or(&snd.path).to_string();
                let picked = *sel == Some(k);
                let l = ui.add_sized([LABEL_W, 20.0], egui::Label::new(RichText::new(name).size(11.5).color(if picked { ACCENT } else { T_SUBDUED })).truncate().sense(Sense::click()));
                if l.on_hover_text(&snd.path).clicked() {
                    *sel = Some(k);
                    request_jump(ui, snd.t);
                }
                ch |= ui.add_sized([56.0, 20.0], egui::DragValue::new(&mut snd.t).speed(0.01).range(0.0..=dur).max_decimals(2).suffix(" s")).changed();
                ch |= ui.add_sized([50.0, 20.0], egui::DragValue::new(&mut snd.gain_db).speed(0.1).range(-80.0..=12.0).max_decimals(1).suffix(" dB")).on_hover_text(if snd.norm == Norm::Peak { "Peak level" } else { "Gain" }).changed();
                if ui.add(egui::Button::new(RichText::new(ph::X).size(11.0)).frame(false)).clicked() {
                    del = Some(k);
                }
            });
            if *sel == Some(k) {
                ui.horizontal(|ui| {
                    ui.add_space(24.0 + LABEL_W);
                    ch |= ui.checkbox(&mut snd.align_peak, "Peak on time").changed();
                    let mut cut = snd.length.is_some();
                    if ui.checkbox(&mut cut, "Cut").changed() {
                        snd.length = cut.then_some(1.0);
                        ch = true;
                    }
                    if let Some(len) = &mut snd.length {
                        ch |= ui.add_sized([50.0, 20.0], egui::DragValue::new(len).speed(0.01).range(0.01..=60.0).max_decimals(2).suffix(" s")).changed();
                    }
                });
            }
        }
        if let Some(k) = del {
            s.sounds.remove(k);
            *sel = None;
            ch = true;
        }
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            if ui.button(format!("{}  Sound at playhead…", ph::PLUS)).clicked() {
                let dir = if root.join("assets/audio/sfx").is_dir() { root.join("assets/audio/sfx") } else { root.to_path_buf() };
                if let Some(p) = rfd::FileDialog::new().add_filter("Sound", &["wav", "mp3", "m4a", "aac", "flac", "ogg"]).set_directory(dir).pick_file() {
                    let path = p.strip_prefix(root).unwrap_or(&p).display().to_string();
                    s.sounds.push(Sound { path, t, gain_db: -22.0, norm: Norm::Peak, align_peak: false, length: None, fade_in: 0.02, fade_out: 0.02 });
                    *sel = Some(s.sounds.len() - 1);
                    ch = true;
                }
            }
        });
    });
    section(ui, ph::SLIDERS_HORIZONTAL, "Master", |ui| {
        ch |= path_row(ui, ph::WIND, "Room tone", s.bed.as_ref().map(|b| b.path.clone()), root, &["wav", "mp3", "m4a"], |p| {
            s.bed = p.map(|path| Bed { path, rms_db: -38.0, fade_in: 0.0, fade_out: 0.0 });
        });
        if let Some(b) = &mut s.bed {
            ch |= num(ui, "Room tone RMS", &mut b.rms_db, 0.1);
        }
        let mut on = s.master.is_some();
        if switch(ui, &mut on, "Limiter and AAC settings") {
            s.master = on.then(Master::default);
            ch = true;
        }
        if let Some(m) = &mut s.master {
            ch |= num(ui, "Ceiling (dBFS)", &mut m.limiter_db, 0.05);
            m.limiter_db = m.limiter_db.clamp(-24.0, 0.0);
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                label(ui, "Limiter");
                let mode = m.limiter.as_ref().map(|l| l.mode).unwrap_or_default();
                let mut pick = mode;
                egui::ComboBox::from_id_salt("lim_mode").width(86.0).selected_text(if mode == LimiterMode::SamplePeak { "sample peak" } else { "true peak" }).show_ui(ui, |ui| {
                    ui.selectable_value(&mut pick, LimiterMode::TruePeak, "true peak").on_hover_text("music_mix.py: holds the ceiling, inter-sample peaks too");
                    ui.selectable_value(&mut pick, LimiterMode::SamplePeak, "sample peak").on_hover_text("sfx_mix.py: one-pole attack and release on sample peaks");
                });
                if pick != mode {
                    m.limiter.get_or_insert_with(Limiter::default).mode = pick;
                    ch = true;
                }
            });
            if let Some(l) = &mut m.limiter {
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    label(ui, "Look · att · rel");
                    ch |= ui.add_sized([44.0, 20.0], egui::DragValue::new(&mut l.lookahead_ms).speed(0.05).range(0.0..=20.0).max_decimals(1).suffix(" ms")).on_hover_text("Look-ahead").changed();
                    if l.mode == LimiterMode::SamplePeak {
                        ch |= ui.add_sized([44.0, 20.0], egui::DragValue::new(&mut l.attack_ms).speed(0.05).range(0.01..=50.0).max_decimals(1).suffix(" ms")).on_hover_text("Attack").changed();
                    }
                    ch |= ui.add_sized([50.0, 20.0], egui::DragValue::new(&mut l.release_ms).speed(1.0).range(1.0..=2000.0).max_decimals(0).suffix(" ms")).on_hover_text("Release").changed();
                });
            }
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                label(ui, "AAC bitrate");
                egui::ComboBox::from_id_salt("bitrate").width(86.0).selected_text(m.bitrate.clone()).show_ui(ui, |ui| {
                    for b in ["128k", "192k", "256k", "320k"] {
                        if ui.selectable_label(m.bitrate == b, b).clicked() {
                            m.bitrate = b.into();
                            ch = true;
                        }
                    }
                });
            });
        }
    });
    ch
}

/// Type a clip's length (its linked partners follow).
fn set_length(app: &mut App, i: usize, len: f32) {
    let root = app.assets.root.clone();
    let mut who = vec![i];
    who.extend(cutout_core::link::partners(&app.scene, i));
    let t = app.scene.layers[i].t_in + len;
    cutout_core::cut::trim_out(&mut app.scene, &root, &who, t, app.ripple);
    app.edited();
}

/// What to export: a video, a GIF, or a clip for another editor.
pub fn export_window(app: &mut App, ctx: &egui::Context) {
    use crate::ExportKind as K;
    if !app.show_export {
        return;
    }
    let mut open = true;
    let mut go = false;
    egui::Window::new("Export").open(&mut open).collapsible(false).resizable(false).anchor(egui::Align2::RIGHT_TOP, [-10.0, 44.0]).show(ctx, |ui| {
        ui.set_width(270.0);
        let o = &mut app.export_opts;
        ui.horizontal(|ui| {
            for (k, name, tip) in [(K::Mp4, "Video", "MP4 with sound: Instagram, YouTube, messages"), (K::Gif, "GIF", "No sound, loops"), (K::Mov, "ProRes", "MOV that keeps see-through parts, for another editor (big)")] {
                if ui.add_sized([82.0, 28.0], egui::SelectableLabel::new(o.kind == k, name)).on_hover_text(tip).clicked() {
                    o.kind = k;
                }
            }
        });
        ui.add_space(6.0);
        let gif = o.kind == K::Gif;
        let long = app.scene.width.max(app.scene.height);
        let sides: &[u32] = if gif { &[320, 480, 640, 800, 1080] } else { &[1280, 1920, 2560] };
        let cur = if gif { &mut o.gif_side } else { &mut o.side };
        ui.horizontal_wrapped(|ui| {
            label(ui, "Size");
            for &v in sides.iter().filter(|&&v| v < long) {
                ui.selectable_value(cur, Some(v), format!("{v}"));
            }
            ui.selectable_value(cur, None, "Full");
        });
        if gif {
            ui.horizontal(|ui| {
                label(ui, "Frames");
                for f in [10, 15, 25] {
                    ui.selectable_value(&mut o.gif_fps, f, format!("{f} a second"));
                }
            });
        }
        ui.add_space(4.0);
        let (w, h) = o.size(&app.scene);
        ui.label(RichText::new(format!("{w}×{h}, {:.1} s", app.scene.duration)).size(11.5).color(T_SUBDUED));
        if gif && app.scene.duration > 15.0 {
            ui.label(RichText::new("Long GIFs get huge: trim it, or make it smaller.").size(11.5).color(ACCENT));
        }
        ui.add_space(6.0);
        let b = egui::Button::new(RichText::new(format!("Export {}", if gif { "GIF" } else { "video" })).color(Color32::from_rgb(20, 16, 12)).strong()).fill(ACCENT).min_size(vec2(ui.available_width(), 28.0));
        go = ui.add_enabled(app.export.is_none(), b).clicked();
    });
    app.show_export = open && !go;
    if go {
        app.start_export();
    }
}
