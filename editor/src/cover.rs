//! Cover art for audio files: the picture embedded in the file (ffmpeg pulls
//! the attached picture), else an image with the same stem next to it
//! (.jpg/.png/.webp), else a placeholder square colored from the file name.
//! Extracted off the UI thread once per file and kept in memory.

use eframe::egui::{self, pos2, Color32, Rect};
use egui_phosphor::regular as ph;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

enum Slot {
    Loading,
    Done(Option<egui::ColorImage>),
    Tex(egui::TextureHandle),
    None,
}

fn covers() -> &'static Mutex<HashMap<PathBuf, Slot>> {
    static C: OnceLock<Mutex<HashMap<PathBuf, Slot>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// The file's cover as an image (blocking: call off the UI thread).
pub fn extract(path: &Path) -> Option<image::RgbaImage> {
    let out = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(path)
        .args(["-an", "-frames:v", "1", "-f", "image2pipe", "-vcodec", "png", "pipe:1"])
        .stderr(std::process::Stdio::null())
        .output()
        .ok();
    if let Some(img) = out.filter(|o| !o.stdout.is_empty()).and_then(|o| image::load_from_memory(&o.stdout).ok()) {
        return Some(img.to_rgba8());
    }
    for ext in ["jpg", "jpeg", "png", "webp"] {
        let side = path.with_extension(ext);
        if side.is_file() {
            if let Ok(img) = image::open(&side) {
                return Some(img.to_rgba8());
            }
        }
    }
    None
}

/// Shrunk to fit `px` for the UI.
pub fn to_color_image(img: &image::RgbaImage, px: u32) -> egui::ColorImage {
    let (w, h) = (img.width().max(1), img.height().max(1));
    let k = (px as f32 / w.max(h) as f32).min(1.0);
    let img = if k < 1.0 { image::imageops::thumbnail(img, ((w as f32 * k).round() as u32).max(1), ((h as f32 * k).round() as u32).max(1)) } else { img.clone() };
    egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw())
}

/// The cover texture, once it's ready (None while loading or when there is none).
pub fn texture(ctx: &egui::Context, path: &Path) -> Option<egui::TextureHandle> {
    let mut map = covers().lock().unwrap();
    match map.get_mut(path) {
        Some(Slot::Tex(t)) => return Some(t.clone()),
        Some(Slot::Loading) | Some(Slot::None) => return None,
        Some(slot @ Slot::Done(_)) => {
            let Slot::Done(img) = std::mem::replace(slot, Slot::None) else { unreachable!() };
            if let Some(img) = img {
                let t = ctx.load_texture(format!("cover:{}", path.display()), img, egui::TextureOptions::LINEAR);
                *slot = Slot::Tex(t.clone());
                return Some(t);
            }
            return None;
        }
        None => {}
    }
    map.insert(path.to_path_buf(), Slot::Loading);
    let (p, ctx) = (path.to_path_buf(), ctx.clone());
    std::thread::spawn(move || {
        let img = extract(&p).map(|i| to_color_image(&i, 256));
        covers().lock().unwrap().insert(p, Slot::Done(img));
        ctx.request_repaint();
    });
    None
}

/// A steady color for a name (the placeholder's).
pub fn name_color(name: &str) -> Color32 {
    let mut h: u32 = 2166136261;
    for b in name.bytes() {
        h = (h ^ b as u32).wrapping_mul(16777619);
    }
    let hue = (h % 360) as f32 / 360.0;
    let c = egui::ecolor::Hsva::new(hue, 0.45, 0.55, 1.0);
    c.into()
}

/// Draw the cover of `path` (or its placeholder) into `rect`.
pub fn paint(p: &egui::Painter, rect: Rect, path: &Path) {
    let name = path.file_stem().map_or(String::new(), |s| s.to_string_lossy().to_string());
    match texture(p.ctx(), path) {
        Some(t) => {
            // center-crop to the square
            let [w, h] = t.size();
            let (w, h) = (w as f32, h as f32);
            let uv = if w > h { Rect::from_min_max(pos2((1.0 - h / w) / 2.0, 0.0), pos2((1.0 + h / w) / 2.0, 1.0)) } else { Rect::from_min_max(pos2(0.0, (1.0 - w / h) / 2.0), pos2(1.0, (1.0 + w / h) / 2.0)) };
            p.image(t.id(), rect, uv, Color32::WHITE);
        }
        None => placeholder(p, rect, &name),
    }
}

pub fn placeholder(p: &egui::Painter, rect: Rect, name: &str) {
    let c = name_color(name);
    p.rect_filled(rect, 3.0, c);
    p.text(rect.center(), egui::Align2::CENTER_CENTER, ph::MUSIC_NOTES, egui::FontId::proportional(rect.height() * 0.5), Color32::from_white_alpha(210));
}

/// An inspector row: the cover and the file name.
pub fn row(ui: &mut egui::Ui, root: &Path, rel: &str) {
    let abs = if Path::new(rel).is_absolute() { PathBuf::from(rel) } else { root.join(rel) };
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        let (r, resp) = ui.allocate_exact_size(egui::vec2(56.0, 56.0), egui::Sense::hover());
        paint(ui.painter(), r, &abs);
        let has = texture(ui.ctx(), &abs).is_some();
        resp.on_hover_text(if has { "Cover art (embedded in the file, or an image with the same name next to it)" } else { "No cover art: embed one in the file, or put an image with the same name (.jpg/.png/.webp) next to it" });
        ui.vertical(|ui| {
            ui.add_space(8.0);
            let name = abs.file_name().map_or(String::new(), |n| n.to_string_lossy().to_string());
            ui.label(egui::RichText::new(name).size(12.0).color(crate::timeline::T_DEFAULT));
            let dir = rel.rsplit_once('/').map_or("", |d| d.0);
            ui.label(egui::RichText::new(dir).size(10.5).color(crate::timeline::T_SUBDUED));
        });
    });
}
