//! Mock platform UI drawn over the stage, so you can see what the app will
//! cover: Instagram Reels, YouTube Shorts, the YouTube player, or plain
//! title-safe boxes. Positions are in the platform's own canvas px
//! (1080×1920 or 1920×1080), measured off real screenshots, and stretched
//! to whatever canvas the scene has.

use eframe::egui::{self, epaint, pos2, Align2, Color32, FontFamily, FontId, Pos2, Rect, Stroke};
use egui_phosphor::regular as ph;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Overlay {
    /// Reels for vertical canvases, the YouTube player for wide ones, boxes otherwise.
    #[default]
    Auto,
    Reels,
    Shorts,
    YouTube,
    TitleSafe,
}

impl Overlay {
    pub const ALL: [Overlay; 5] = [Overlay::Auto, Overlay::Reels, Overlay::Shorts, Overlay::YouTube, Overlay::TitleSafe];
    pub fn label(self) -> &'static str {
        match self {
            Overlay::Auto => "Match the canvas",
            Overlay::Reels => "Instagram Reels",
            Overlay::Shorts => "YouTube Shorts",
            Overlay::YouTube => "YouTube player",
            Overlay::TitleSafe => "Title / action safe",
        }
    }
    pub fn icon(self) -> &'static str {
        match self {
            Overlay::Auto => ph::MAGIC_WAND,
            Overlay::Reels => ph::INSTAGRAM_LOGO,
            Overlay::Shorts => ph::YOUTUBE_LOGO,
            Overlay::YouTube => ph::MONITOR_PLAY,
            Overlay::TitleSafe => ph::FRAME_CORNERS,
        }
    }
    pub fn resolve(self, w: f32, h: f32) -> Overlay {
        match self {
            Overlay::Auto if h > w * 1.5 => Overlay::Reels,
            Overlay::Auto if w > h * 1.3 => Overlay::YouTube,
            Overlay::Auto => Overlay::TitleSafe,
            o => o,
        }
    }
}

/// Maps platform px to screen points inside the canvas rect.
struct Map {
    r: Rect,
    sx: f32,
    sy: f32,
}
impl Map {
    fn at(&self, x: f32, y: f32) -> Pos2 {
        pos2(self.r.min.x + x * self.sx, self.r.min.y + y * self.sy)
    }
    fn rect(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect::from_min_max(self.at(x0, y0), self.at(x1, y1))
    }
    fn font(&self, px: f32) -> FontId {
        FontId::proportional((px * self.sx).max(4.0))
    }
    fn bold(&self, px: f32) -> FontId {
        FontId::new((px * self.sx).max(4.0), FontFamily::Name("bold".into()))
    }
}

const WHITE: Color32 = Color32::from_rgba_premultiplied(245, 245, 245, 245);

/// Text with the soft drop shadow the apps put under their overlay text.
fn txt(p: &egui::Painter, pos: Pos2, align: Align2, s: &str, font: FontId, color: Color32) {
    let off = (font.size * 0.05).max(0.6);
    p.text(pos + egui::vec2(0.0, off), align, s, font.clone(), Color32::from_black_alpha(110));
    p.text(pos, align, s, font, color);
}

/// Vertical gradient between two colors (the scrims behind app chrome).
fn scrim(p: &egui::Painter, r: Rect, top: Color32, bottom: Color32) {
    let mut m = epaint::Mesh::default();
    m.colored_vertex(r.left_top(), top);
    m.colored_vertex(r.right_top(), top);
    m.colored_vertex(r.left_bottom(), bottom);
    m.colored_vertex(r.right_bottom(), bottom);
    m.add_triangle(0, 1, 2);
    m.add_triangle(1, 3, 2);
    p.add(egui::Shape::mesh(m));
}

fn status_bar(p: &egui::Painter, m: &Map) {
    txt(p, m.at(110.0, 88.0), Align2::CENTER_CENTER, "3:30", m.bold(44.0), WHITE);
    txt(p, m.at(842.0, 88.0), Align2::CENTER_CENTER, ph::CELL_SIGNAL_FULL, m.font(46.0), WHITE);
    txt(p, m.at(908.0, 88.0), Align2::CENTER_CENTER, ph::WIFI_HIGH, m.font(46.0), WHITE);
    txt(p, m.at(985.0, 88.0), Align2::CENTER_CENTER, ph::BATTERY_FULL, m.font(56.0), WHITE);
}

fn rail_button(p: &egui::Painter, m: &Map, x: f32, y: f32, icon: &str, size: f32, label: &str) {
    txt(p, m.at(x, y), Align2::CENTER_CENTER, icon, m.font(size), WHITE);
    if !label.is_empty() {
        txt(p, m.at(x, y + size * 0.95), Align2::CENTER_CENTER, label, m.bold(28.0), WHITE);
    }
}

fn avatar(p: &egui::Painter, m: &Map, x: f32, y: f32, r: f32) {
    let c = m.at(x, y);
    let rr = r * m.sx;
    p.circle_filled(c, rr, Color32::from_rgb(232, 196, 120));
    p.circle_stroke(c, rr, Stroke::new((3.0 * m.sx).max(0.6), WHITE));
    p.text(c, Align2::CENTER_CENTER, ph::USER, m.font(r * 1.2), Color32::from_rgb(70, 50, 30));
}

/// Where the repo says text must not go (bottom 20%, right icon rail):
/// a faint line so the mock reads first.
fn text_limit(p: &egui::Painter, m: &Map) {
    let s = Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 110, 110, 110));
    let y = 1536.0;
    let (a, b) = (m.at(0.0, y), m.at(1080.0, y));
    let mut x = a.x;
    while x < b.x {
        p.line_segment([pos2(x, a.y), pos2((x + 6.0).min(b.x), a.y)], s);
        x += 11.0;
    }
    txt(p, m.at(16.0, y - 8.0), Align2::LEFT_BOTTOM, "keep text above", m.font(22.0), Color32::from_rgba_unmultiplied(255, 150, 150, 170));
}

fn reels(p: &egui::Painter, m: &Map, user: &str) {
    scrim(p, m.rect(0.0, 0.0, 1080.0, 300.0), Color32::from_black_alpha(90), Color32::TRANSPARENT);
    scrim(p, m.rect(0.0, 1380.0, 1080.0, 1920.0), Color32::TRANSPARENT, Color32::from_black_alpha(150));
    status_bar(p, m);
    // header: Reels feed title + camera
    txt(p, m.at(44.0, 226.0), Align2::LEFT_CENTER, "Reels", m.bold(58.0), WHITE);
    txt(p, m.at(218.0, 230.0), Align2::LEFT_CENTER, ph::CARET_DOWN, m.font(34.0), WHITE);
    txt(p, m.at(1010.0, 226.0), Align2::CENTER_CENTER, ph::CAMERA, m.font(62.0), WHITE);
    // action rail
    let x = 998.0;
    rail_button(p, m, x, 957.0, ph::HEART, 74.0, "36");
    rail_button(p, m, x, 1139.0, ph::CHAT_CIRCLE, 70.0, "1");
    rail_button(p, m, x, 1327.0, ph::REPEAT, 66.0, "");
    rail_button(p, m, x, 1456.0, ph::PAPER_PLANE_TILT, 68.0, "2");
    rail_button(p, m, x, 1644.0, ph::BOOKMARK_SIMPLE, 68.0, "22");
    rail_button(p, m, x, 1826.0, ph::DOTS_THREE, 60.0, "");
    // author row + caption
    avatar(p, m, 92.0, 1744.0, 46.0);
    txt(p, m.at(162.0, 1744.0), Align2::LEFT_CENTER, user, m.bold(34.0), WHITE);
    let fw = user.chars().count() as f32 * 19.0;
    let fx = 162.0 + fw + 30.0;
    let pill = m.rect(fx, 1712.0, fx + 140.0, 1776.0);
    p.rect_stroke(pill, 14.0 * m.sx, Stroke::new((2.4 * m.sx).max(0.6), Color32::from_white_alpha(200)), egui::StrokeKind::Inside);
    txt(p, pill.center(), Align2::CENTER_CENTER, "Follow", m.bold(31.0), WHITE);
    txt(p, m.at(43.0, 1838.0), Align2::LEFT_CENTER, "Your caption shows here… more", m.font(32.0), WHITE);
    txt(p, m.at(43.0, 1890.0), Align2::LEFT_CENTER, &format!("{}  {user} · Original audio", ph::MUSIC_NOTES), m.font(27.0), Color32::from_white_alpha(210));
    text_limit(p, m);
}

fn shorts(p: &egui::Painter, m: &Map, user: &str, frac: f32) {
    scrim(p, m.rect(0.0, 0.0, 1080.0, 280.0), Color32::from_black_alpha(80), Color32::TRANSPARENT);
    scrim(p, m.rect(0.0, 1400.0, 1080.0, 1920.0), Color32::TRANSPARENT, Color32::from_black_alpha(160));
    status_bar(p, m);
    txt(p, m.at(880.0, 210.0), Align2::CENTER_CENTER, ph::MAGNIFYING_GLASS, m.font(58.0), WHITE);
    txt(p, m.at(1010.0, 210.0), Align2::CENTER_CENTER, ph::DOTS_THREE_VERTICAL, m.font(58.0), WHITE);
    // rail: round dark buttons with labels under them
    let x = 1002.0;
    for (i, (icon, label)) in [(ph::THUMBS_UP, "1.2K"), (ph::THUMBS_DOWN, "Dislike"), (ph::CHAT_TEXT, "48"), (ph::SHARE_FAT, "Share"), (ph::ARROWS_CLOCKWISE, "Remix")].iter().enumerate() {
        let y = 1010.0 + i as f32 * 150.0;
        p.circle_filled(m.at(x, y), 48.0 * m.sx, Color32::from_black_alpha(70));
        txt(p, m.at(x, y), Align2::CENTER_CENTER, icon, m.font(56.0), WHITE);
        txt(p, m.at(x, y + 70.0), Align2::CENTER_CENTER, label, m.bold(25.0), WHITE);
    }
    // sound thumbnail
    let s = m.rect(x - 38.0, 1760.0, x + 38.0, 1836.0);
    p.rect_filled(s, 12.0 * m.sx, Color32::from_rgb(60, 60, 60));
    p.rect_stroke(s, 12.0 * m.sx, Stroke::new((3.0 * m.sx).max(0.6), WHITE), egui::StrokeKind::Inside);
    // channel row, title, sound
    avatar(p, m, 76.0, 1660.0, 36.0);
    let handle = format!("@{user}");
    txt(p, m.at(128.0, 1660.0), Align2::LEFT_CENTER, &handle, m.bold(31.0), WHITE);
    let fx = 128.0 + handle.chars().count() as f32 * 17.5 + 24.0;
    let pill = m.rect(fx, 1630.0, fx + 172.0, 1690.0);
    p.rect_filled(pill, 30.0 * m.sx, WHITE);
    p.text(pill.center(), Align2::CENTER_CENTER, "Subscribe", m.bold(28.0), Color32::from_rgb(15, 15, 15));
    txt(p, m.at(40.0, 1752.0), Align2::LEFT_CENTER, "Your Short’s title shows here", m.font(33.0), WHITE);
    txt(p, m.at(40.0, 1820.0), Align2::LEFT_CENTER, &format!("{}  Original sound - {user}", ph::MUSIC_NOTE), m.font(27.0), Color32::from_white_alpha(220));
    // progress
    p.rect_filled(m.rect(0.0, 1912.0, 1080.0, 1920.0), 0.0, Color32::from_white_alpha(70));
    p.rect_filled(m.rect(0.0, 1912.0, 1080.0 * frac, 1920.0), 0.0, Color32::from_rgb(255, 0, 51));
    text_limit(p, m);
}

fn youtube(p: &egui::Painter, m: &Map, title: &str, t: f32, dur: f32) {
    let frac = if dur > 0.0 { (t / dur).clamp(0.0, 1.0) } else { 0.0 };
    scrim(p, m.rect(0.0, 0.0, 1920.0, 220.0), Color32::from_black_alpha(140), Color32::TRANSPARENT);
    scrim(p, m.rect(0.0, 820.0, 1920.0, 1080.0), Color32::TRANSPARENT, Color32::from_black_alpha(170));
    txt(p, m.at(56.0, 70.0), Align2::LEFT_CENTER, title, m.font(44.0), WHITE);
    // progress bar
    let (x0, x1, y) = (36.0, 1884.0, 978.0);
    p.rect_filled(m.rect(x0, y - 3.0, x1, y + 3.0), 0.0, Color32::from_white_alpha(80));
    p.rect_filled(m.rect(x0, y - 3.0, x0 + (x1 - x0) * frac.max(0.35), y + 3.0), 0.0, Color32::from_white_alpha(120));
    p.rect_filled(m.rect(x0, y - 3.0, x0 + (x1 - x0) * frac, y + 3.0), 0.0, Color32::from_rgb(255, 0, 51));
    p.circle_filled(m.at(x0 + (x1 - x0) * frac, y), 12.0 * m.sx, Color32::from_rgb(255, 0, 51));
    // controls
    let cy = 1034.0;
    for (x, icon) in [(78.0, ph::PLAY), (168.0, ph::SKIP_FORWARD), (258.0, ph::SPEAKER_HIGH)] {
        txt(p, m.at(x, cy), Align2::CENTER_CENTER, icon, m.font(54.0), WHITE);
    }
    let clock = |s: f32| format!("{}:{:02}", (s / 60.0) as u32, (s % 60.0) as u32);
    txt(p, m.at(320.0, cy), Align2::LEFT_CENTER, &format!("{} / {}", clock(t), clock(dur)), m.font(32.0), WHITE);
    for (x, icon) in [(1520.0, ph::CLOSED_CAPTIONING), (1610.0, ph::GEAR), (1700.0, ph::PICTURE_IN_PICTURE), (1790.0, ph::RECTANGLE), (1870.0, ph::CORNERS_OUT)] {
        txt(p, m.at(x, cy), Align2::CENTER_CENTER, icon, m.font(52.0), WHITE);
    }
}

fn title_safe(p: &egui::Painter, r: Rect) {
    for (inset, a, label) in [(0.035, 70, "action safe"), (0.05, 120, "title safe")] {
        let rr = r.shrink2(egui::vec2(r.width() * inset, r.height() * inset));
        p.rect_stroke(rr, 0.0, Stroke::new(1.0_f32, Color32::from_white_alpha(a)), egui::StrokeKind::Inside);
        p.text(rr.left_top() + egui::vec2(4.0, 3.0), Align2::LEFT_TOP, label, FontId::proportional(10.0), Color32::from_white_alpha(a + 40));
    }
}

/// Draw the overlay over the canvas rect `r` (screen points).
pub fn draw(p: &egui::Painter, r: Rect, which: Overlay, canvas: (f32, f32), user: &str, title: &str, t: f32, dur: f32) {
    let (w, h) = canvas;
    let which = which.resolve(w, h);
    let (bw, bh) = if which == Overlay::YouTube { (1920.0, 1080.0) } else { (1080.0, 1920.0) };
    let m = Map { r, sx: r.width() / bw, sy: r.height() / bh };
    match which {
        Overlay::Reels => reels(p, &m, user),
        Overlay::Shorts => shorts(p, &m, user, if dur > 0.0 { (t / dur).clamp(0.0, 1.0) } else { 0.0 }),
        Overlay::YouTube => youtube(p, &m, title, t, dur),
        _ => title_safe(p, r),
    }
    // centre lines, faint
    let mid = Stroke::new(1.0_f32, Color32::from_white_alpha(14));
    p.line_segment([pos2(r.center().x, r.min.y), pos2(r.center().x, r.max.y)], mid);
    p.line_segment([pos2(r.min.x, r.center().y), pos2(r.max.x, r.center().y)], mid);
}
