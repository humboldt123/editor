//! What a media file is (ffprobe, cached) and how to read it upright and in
//! the right colors: phone videos carry a rotation tag, iPhone clips are
//! usually HLG BT.2020 (HDR), photos carry an EXIF orientation. The scene is
//! 8-bit BT.709, so HDR and wide-gamut video goes through a 3D LUT made here
//! (ffmpeg's `lut3d`, which every build has; zscale/libplacebo often aren't).

use anyhow::{anyhow, Context, Result};
use image::{DynamicImage, ImageDecoder, ImageReader};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Media {
    /// Size as shown (after the rotation tag); 0 when there's no video.
    pub w: u32,
    pub h: u32,
    /// Seconds of picture (of sound, for an audio file).
    pub duration: f64,
    pub fps: f32,
    pub has_audio: bool,
    pub alpha: bool,
    /// Turned a quarter by its rotation tag.
    pub turned: bool,
    pub transfer: String,
    pub primaries: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hdr {
    Hlg,
    Pq,
}

impl Media {
    pub fn hdr(&self) -> Option<Hdr> {
        match self.transfer.as_str() {
            "arib-std-b67" => Some(Hdr::Hlg),
            "smpte2084" => Some(Hdr::Pq),
            _ => None,
        }
    }
    fn wide(&self) -> Option<&'static str> {
        match self.primaries.as_str() {
            "bt2020" => Some("2020"),
            "smpte432" | "smpte431" => Some("p3"),
            _ => None,
        }
    }
    /// Needs converting to the scene's BT.709.
    pub fn needs_lut(&self) -> bool {
        self.hdr().is_some() || self.wide().is_some()
    }
    /// ffmpeg filters that take decoded frames to BT.709 RGB (None: already there).
    pub fn color_filter(&self) -> Option<String> {
        if !self.needs_lut() {
            return None;
        }
        let p = lut_file(self.hdr(), self.wide().unwrap_or("709")).ok()?;
        Some(format!("format=gbrp10le,lut3d=file='{}':interp=tetrahedral", p.display()))
    }
    /// "4K HDR" and such, for people. None for a plain clip.
    pub fn color_label(&self) -> Option<&'static str> {
        match (self.hdr(), self.wide()) {
            (Some(Hdr::Hlg), _) => Some("HDR (HLG)"),
            (Some(Hdr::Pq), _) => Some("HDR (PQ)"),
            (None, Some(_)) => Some("wide color"),
            _ => None,
        }
    }
}

type Key = (PathBuf, Option<SystemTime>);

/// ffprobe `path`, remembered until the file changes.
pub fn media(path: &Path) -> Result<Arc<Media>> {
    static C: OnceLock<Mutex<HashMap<Key, Arc<Media>>>> = OnceLock::new();
    let c = C.get_or_init(Default::default);
    let key = (path.to_path_buf(), std::fs::metadata(path).and_then(|m| m.modified()).ok());
    if let Some(m) = c.lock().unwrap().get(&key) {
        return Ok(m.clone());
    }
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-show_streams", "-show_format", "-of", "json"])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| anyhow!("ffprobe: {e} (is ffmpeg installed?)"))?;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
    let m = Arc::new(parse(&v).ok_or_else(|| anyhow!("ffprobe could not read {}", path.display()))?);
    c.lock().unwrap().insert(key, m.clone());
    Ok(m)
}

fn parse(v: &serde_json::Value) -> Option<Media> {
    let streams = v["streams"].as_array()?;
    let s = |x: &serde_json::Value| x.as_str().unwrap_or("").to_string();
    let secs = |x: &serde_json::Value| x["duration"].as_str().and_then(|d| d.parse::<f64>().ok()).filter(|d| *d > 0.0);
    let mut m = Media { fps: 30.0, ..Default::default() };
    m.has_audio = streams.iter().any(|x| x["codec_type"] == "audio");
    // cover art in an mp3 is a "video" stream too
    let vid = streams.iter().find(|x| x["codec_type"] == "video" && x["disposition"]["attached_pic"].as_i64() != Some(1));
    m.duration = vid.and_then(secs).or_else(|| secs(&v["format"])).unwrap_or(0.0);
    if let Some(x) = vid {
        m.w = x["width"].as_u64().unwrap_or(0) as u32;
        m.h = x["height"].as_u64().unwrap_or(0) as u32;
        let rot = x["side_data_list"].as_array().into_iter().flatten().find_map(|d| d["rotation"].as_f64()).unwrap_or(0.0);
        m.turned = (rot.abs().round() as i64) % 180 == 90;
        if m.turned {
            std::mem::swap(&mut m.w, &mut m.h);
        }
        let rate = |k: &str| {
            let (a, b) = x[k].as_str()?.split_once('/')?;
            let (a, b) = (a.parse::<f32>().ok()?, b.parse::<f32>().ok()?);
            (a > 0.0 && b > 0.0).then(|| a / b)
        };
        // phones record a variable rate: the average is the real one
        m.fps = rate("avg_frame_rate").or_else(|| rate("r_frame_rate")).unwrap_or(30.0);
        let pf = s(&x["pix_fmt"]);
        m.alpha = ["yuva", "ya", "gbrap"].iter().any(|p| pf.starts_with(p)) || ["rgba", "argb", "bgra", "abgr"].iter().any(|p| pf.contains(p));
        m.transfer = s(&x["color_transfer"]);
        m.primaries = s(&x["color_primaries"]);
    }
    ((m.w > 0 && m.h > 0) || m.has_audio).then_some(m)
}

// ------------------------------------------------------------ color LUT

const LUT_N: usize = 49;
/// Bump when the math below changes.
const LUT_VERSION: u32 = 1;
/// Nits of ordinary white in HDR video (BT.2408), and the peak that maps to full white.
const WHITE: f64 = 203.0;
const PEAK: f64 = 1000.0;

fn lut_file(hdr: Option<Hdr>, prim: &str) -> Result<PathBuf> {
    static MAKING: Mutex<()> = Mutex::new(());
    let _g = MAKING.lock().unwrap();
    let dir = std::env::temp_dir().join("cutout_luts");
    let t = match hdr {
        Some(Hdr::Hlg) => "hlg",
        Some(Hdr::Pq) => "pq",
        None => "sdr",
    };
    let p = dir.join(format!("{t}_{prim}_v{LUT_VERSION}.cube"));
    if !p.is_file() {
        std::fs::create_dir_all(&dir)?;
        let mut s = format!("LUT_3D_SIZE {LUT_N}\n");
        let at = |i: usize| i as f64 / (LUT_N - 1) as f64;
        for b in 0..LUT_N {
            for g in 0..LUT_N {
                for r in 0..LUT_N {
                    let c = to_709([at(r), at(g), at(b)], hdr, prim);
                    s += &format!("{:.6} {:.6} {:.6}\n", c[0], c[1], c[2]);
                }
            }
        }
        let part = p.with_extension(format!("{}.part", std::process::id()));
        std::fs::write(&part, s)?;
        std::fs::rename(&part, &p)?;
    }
    Ok(p)
}

/// One color (0..1 signal values) to BT.709 signal values.
fn to_709(c: [f64; 3], hdr: Option<Hdr>, prim: &str) -> [f64; 3] {
    // to light, with 1.0 = ordinary white
    let lin = match hdr {
        Some(Hdr::Hlg) => {
            let inv = |e: f64| if e <= 0.5 { e * e / 3.0 } else { (((e - 0.55991073) / 0.17883277).exp() + 0.28466892) / 12.0 };
            let s = c.map(inv);
            let y = 0.2627 * s[0] + 0.6780 * s[1] + 0.0593 * s[2];
            // the display's system gamma (1.2 at 1000 nits)
            let k = if y > 0.0 { y.powf(0.2) } else { 0.0 };
            s.map(|v| v * k * PEAK / WHITE)
        }
        Some(Hdr::Pq) => c.map(|e| {
            let (m1, m2, c1, c2, c3) = (0.1593017578125, 78.84375, 0.8359375, 18.8515625, 18.6875);
            let p = e.powf(1.0 / m2);
            ((p - c1).max(0.0) / (c2 - c3 * p)).powf(1.0 / m1) * 10000.0 / WHITE
        }),
        None => c.map(|e| e.powf(2.2)),
    };
    let m: [[f64; 3]; 3] = match prim {
        "2020" => [[1.6605, -0.5876, -0.0728], [-0.1246, 1.1329, -0.0083], [-0.0182, -0.1006, 1.1187]],
        "p3" => [[1.2249, -0.2249, 0.0], [-0.0420, 1.0420, 0.0], [-0.0196, -0.0786, 1.0983]],
        _ => [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
    };
    let mut o = [0, 1, 2].map(|i| (0..3).map(|j| m[i][j] * lin[j]).sum::<f64>());
    // colors outside 709 go toward gray just enough to fit (clipping shifts the hue)
    let y = (0.2126 * o[0] + 0.7152 * o[1] + 0.0722 * o[2]).max(0.0);
    let lo = o[0].min(o[1]).min(o[2]);
    if lo < 0.0 {
        let k = y / (y - lo).max(1e-9);
        o = o.map(|v| y + (v - y) * k);
    }
    if hdr.is_some() {
        // untouched up to half white, then highlights roll off to full white at the peak
        let top = o[0].max(o[1]).max(o[2]);
        let (knee, max) = (0.5, PEAK / WHITE);
        if top > knee {
            let (s, sm) = ((top.min(max) - knee) / (1.0 - knee), (max - knee) / (1.0 - knee));
            let mapped = knee + (1.0 - knee) * (s * (1.0 + s / (sm * sm)) / (1.0 + s));
            let k = mapped / top;
            o = o.map(|v| v * k);
        }
    }
    o.map(|v| v.clamp(0.0, 1.0).powf(1.0 / 2.2))
}

// ------------------------------------------------------------ photos

/// Open a photo the right way up (EXIF orientation).
pub fn open_image(path: &Path) -> Result<DynamicImage> {
    let ctx = || format!("opening {}", path.display());
    // by content: plenty of files have the wrong extension
    let mut dec = ImageReader::open(path).with_context(ctx)?.with_guessed_format().with_context(ctx)?.into_decoder().with_context(ctx)?;
    let o = dec.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(dec).with_context(ctx)?;
    img.apply_orientation(o);
    Ok(img)
}

/// A photo's size the right way up, without decoding it.
pub fn image_size(path: &Path) -> Result<(u32, u32)> {
    use image::metadata::Orientation as O;
    let ctx = || format!("reading {}", path.display());
    let mut dec = ImageReader::open(path).with_context(ctx)?.with_guessed_format().with_context(ctx)?.into_decoder().with_context(ctx)?;
    let (w, h) = dec.dimensions();
    Ok(match dec.orientation() {
        Ok(O::Rotate90 | O::Rotate270 | O::Rotate90FlipH | O::Rotate270FlipH) => (h, w),
        _ => (w, h),
    })
}

/// Filters and flags for writing BT.709 video from RGB frames: the right
/// matrix, and tags saying so (untagged HD is shown as BT.709 by every player,
/// while ffmpeg's own default is BT.601, which turns reds orange).
pub const EXPORT_VF: &str = "scale=out_color_matrix=bt709:out_range=tv,setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709:range=tv";
pub const EXPORT_TAGS: [&str; 8] = ["-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_rotation_color_and_sound() {
        let v = serde_json::json!({"streams": [
            {"codec_type": "audio"},
            {"codec_type": "video", "width": 3840, "height": 2160, "avg_frame_rate": "60000/1001", "duration": "4.5", "pix_fmt": "yuv420p10le",
             "color_transfer": "arib-std-b67", "color_primaries": "bt2020", "side_data_list": [{"rotation": -90}]}],
            "format": {"duration": "4.6"}});
        let m = parse(&v).unwrap();
        assert_eq!((m.w, m.h, m.has_audio, m.duration), (2160, 3840, true, 4.5));
        assert!((m.fps - 59.94).abs() < 0.01);
        assert_eq!(m.hdr(), Some(Hdr::Hlg));
        // an mp3 with cover art is sound, not a video
        let a = parse(&serde_json::json!({"streams": [{"codec_type": "audio"}, {"codec_type": "video", "width": 600, "height": 600, "disposition": {"attached_pic": 1}}], "format": {"duration": "90"}})).unwrap();
        assert_eq!((a.w, a.duration, a.has_audio), (0, 90.0, true));
    }

    #[test]
    fn hdr_maps_to_sensible_sdr() {
        let gray = |e: f64, h| to_709([e, e, e], Some(h), "2020");
        // neutral stays neutral, black is black, peak is full white
        for e in [0.0, 0.3, 0.75, 1.0] {
            let c = gray(e, Hdr::Hlg);
            assert!((c[0] - c[1]).abs() < 2e-3 && (c[1] - c[2]).abs() < 2e-3, "{c:?}");
        }
        assert!(gray(0.0, Hdr::Hlg)[0] < 1e-6 && gray(1.0, Hdr::Hlg)[0] > 0.995);
        // ordinary white (75% HLG, 58% PQ) lands bright with room above it
        for (e, h) in [(0.75, Hdr::Hlg), (0.5807, Hdr::Pq)] {
            let w = gray(e, h)[1];
            assert!((0.84..0.93).contains(&w), "{h:?} white {w}");
        }
        // brighter in, brighter out
        let mut last = -1.0;
        for i in 0..=100 {
            let v = gray(i as f64 / 100.0, Hdr::Hlg)[1];
            assert!(v >= last - 1e-9);
            last = v;
        }
    }
}
