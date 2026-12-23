//! `cutout ingest`: copy a pile of photos, videos and sounds into a project's
//! assets/, named by when they were taken (`2026-07-17_1530_name.jpg`), so
//! sorting by name is sorting by time.
//!
//! The date comes from, in order: the photo's EXIF (DateTimeOriginal), the
//! video's creation time, a date in the filename, the file's modified time.
//! Times are US Eastern, wherever the computer is: ones that say their zone
//! (UTC video times, EXIF with an offset) are converted, others are taken as
//! they are. The originals are only ever read.

use crate::library::MediaKind;
use crate::{cut, probe};
use anyhow::{bail, Context, Result};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

// ------------------------------------------------------------------- dates

/// A wall-clock time: seconds since 1970-01-01 00:00 on the clock's own calendar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Stamp(pub i64);

/// Days since 1970-01-01 of a date (Howard Hinnant's days_from_civil).
fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468
}
fn civil(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, doy - (153 * mp + 2) / 5 + 1)
}

impl Stamp {
    pub fn new(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> Option<Stamp> {
        let ok = (1995..2100).contains(&y) && (1..=12).contains(&mo) && (1..=31).contains(&d) && (0..24).contains(&h) && (0..60).contains(&mi) && (0..=60).contains(&s);
        let n = days(y, mo, d);
        (ok && civil(n) == (y, mo, d)).then_some(Stamp(n * 86400 + h * 3600 + mi * 60 + s))
    }
    /// The clock in New York at a UTC time (daylight time from the second
    /// Sunday of March to the first Sunday of November, at 2 in the morning).
    pub fn eastern(utc: i64) -> Stamp {
        let y = civil((utc - 5 * 3600).div_euclid(86400)).0;
        let sunday = |m: i64, nth: i64| {
            let first = days(y, m, 1);
            // 1970-01-01 was a Thursday
            first + (3 - first).rem_euclid(7) + 7 * (nth - 1)
        };
        let dst = utc >= sunday(3, 2) * 86400 + 7 * 3600 && utc < sunday(11, 1) * 86400 + 6 * 3600;
        Stamp(utc - if dst { 4 } else { 5 } * 3600)
    }
    pub fn of(t: SystemTime) -> Stamp {
        Stamp::eastern(t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64))
    }
    pub fn ymd(self) -> (i64, i64, i64) {
        civil(self.0.div_euclid(86400))
    }
    /// "2026-07-17_1530"
    pub fn prefix(self) -> String {
        let ((y, m, d), s) = (self.ymd(), self.0.rem_euclid(86400));
        format!("{y:04}-{m:02}-{d:02}_{:02}{:02}", s / 3600, s / 60 % 60)
    }
    /// "2026-07"
    pub fn month(self) -> String {
        let (y, m, _) = self.ymd();
        format!("{y:04}-{m:02}")
    }
}

/// "2026:07:17 15:30:12", "2026-07-17T19:30:12.000000Z", "…-0400": the time, and seconds east of UTC if it says.
fn parse_time(s: &str) -> Option<(Stamp, Option<i64>)> {
    let s = s.trim().trim_end_matches('\0');
    let n = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let t = Stamp::new(n(0, 4)?, n(5, 7)?, n(8, 10)?, n(11, 13)?, n(14, 16)?, n(17, 19).unwrap_or(0))?;
    Some((t, zone(s.get(19..).unwrap_or("").trim_start_matches(|c: char| c == '.' || c.is_ascii_digit()))))
}
/// "Z", "-04:00", "+0100"
fn zone(s: &str) -> Option<i64> {
    let s = s.trim().trim_end_matches('\0');
    if s == "Z" {
        return Some(0);
    }
    let sign = match s.chars().next()? {
        '+' => 1,
        '-' => -1,
        _ => return None,
    };
    let d: String = s[1..].chars().filter(|c| c.is_ascii_digit()).collect();
    Some(sign * (d.get(0..2)?.parse::<i64>().ok()? * 3600 + d.get(2..4).and_then(|m| m.parse::<i64>().ok()).unwrap_or(0) * 60))
}
fn to_eastern((t, z): (Stamp, Option<i64>)) -> Stamp {
    z.map_or(t, |z| Stamp::eastern(t.0 - z))
}

/// A photo's DateTimeOriginal (JPEG, HEIC, PNG, WebP, TIFF: the EXIF block is the same in all).
fn exif_date(path: &Path) -> Option<Stamp> {
    let b = std::fs::read(path).ok()?;
    let tiff = |i: usize| b.get(i..i + 4).is_some_and(|h| h == b"II*\0" || h == b"MM\0*");
    if tiff(0) {
        return exif_in(&b);
    }
    for (i, w) in b.windows(4).enumerate() {
        let at = match w {
            b"Exif" if b.get(i + 4..i + 6) == Some(b"\0\0") => i + 6,
            // PNG's chunk; WebP's has a length first
            b"eXIf" => i + 4,
            b"EXIF" => i + 8,
            _ => continue,
        };
        if tiff(at) {
            if let Some(s) = exif_in(&b[at..]) {
                return Some(s);
            }
        }
    }
    None
}
fn exif_in(b: &[u8]) -> Option<Stamp> {
    let le = b[0] == b'I';
    let u16_ = |i: usize| b.get(i..i + 2).map(|v| if le { u16::from_le_bytes([v[0], v[1]]) } else { u16::from_be_bytes([v[0], v[1]]) });
    let u32_ = |i: usize| b.get(i..i + 4).map(|v| if le { u32::from_le_bytes([v[0], v[1], v[2], v[3]]) } else { u32::from_be_bytes([v[0], v[1], v[2], v[3]]) } as usize);
    let tag = |ifd: usize, want: u16| -> Option<usize> { (0..u16_(ifd)? as usize).map(|k| ifd + 2 + k * 12).find(|&e| u16_(e) == Some(want)) };
    let text = |e: usize| -> Option<String> {
        let n = u32_(e + 4)?;
        let at = if n <= 4 { e + 8 } else { u32_(e + 8)? };
        Some(String::from_utf8_lossy(b.get(at..at.checked_add(n)?)?).to_string())
    };
    let exif = u32_(tag(u32_(4)?, 0x8769)? + 8)?;
    // DateTimeOriginal and its offset, else when it was digitized
    [(0x9003, 0x9011), (0x9004, 0x9012)].into_iter().find_map(|(date, off)| {
        let (t, _) = parse_time(&text(tag(exif, date)?)?)?;
        Some(to_eastern((t, tag(exif, off).and_then(text).and_then(|s| zone(&s)))))
    })
}

fn video_date(path: &Path) -> Option<Stamp> {
    let out = std::process::Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "format_tags=creation_time,com.apple.quicktime.creationdate:stream_tags=creation_time", "-of", "json"])
        .arg(path)
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let f = &v["format"]["tags"];
    // when it was filmed; creation_time can be when it was last exported
    let times = [f["com.apple.quicktime.creationdate"].as_str(), f["creation_time"].as_str(), v["streams"].as_array().and_then(|s| s.iter().find_map(|s| s["tags"]["creation_time"].as_str()))];
    let (t, z) = times.into_iter().flatten().find_map(parse_time)?;
    Some(to_eastern((t, z.or(Some(0)))))
}

/// A date in a file's name ("Screenshot 2026-07-17 at 3.30.12 PM",
/// "IMG_20260717_153012"), and whether it gives a time too.
pub fn name_date(name: &str) -> Option<(Stamp, bool)> {
    let b = name.as_bytes();
    let num = |i: usize, n: usize| -> Option<i64> {
        let s = b.get(i..i + n)?;
        s.iter().all(u8::is_ascii_digit).then(|| std::str::from_utf8(s).unwrap().parse().unwrap())
    };
    let digit = |i: usize| b.get(i).is_some_and(u8::is_ascii_digit);
    let sep = |i: usize| b.get(i).is_some_and(|c| b"-_.: ".contains(c));
    for i in 0..b.len() {
        if i > 0 && digit(i - 1) {
            continue;
        }
        let Some(y) = num(i, 4).filter(|y| (1995..2100).contains(y)) else { continue };
        let gap = usize::from(sep(i + 4));
        let (mo, d) = (i + 4 + gap, i + 6 + 2 * gap);
        if gap == 1 && b.get(i + 4) != b.get(i + 7) {
            continue;
        }
        let (Some(m), Some(day)) = (num(mo, 2), num(d, 2)) else { continue };
        let Some(date) = Stamp::new(y, m, day, 0, 0, 0) else { continue };
        let mut j = d + 2;
        if digit(j) {
            continue; // part of a longer number
        }
        // a time right after: "_153012", "_1530", " at 3.30.12 PM", "T15:30:12"
        while b.get(j).is_some_and(|c| b"-_., Tat".contains(c)) {
            j += 1;
        }
        let run = (j..b.len()).take_while(|&k| digit(k)).count();
        let hms = match run {
            6 | 9 => Some((num(j, 2)?, num(j + 2, 2)?, num(j + 4, 2)?, j + 6)),
            4 => Some((num(j, 2)?, num(j + 2, 2)?, 0, j + 4)),
            1 | 2 if sep(j + run) => num(j + run + 1, 2).map(|mi| {
                let e = j + run + 3;
                match num(e + 1, 2).filter(|_| sep(e)) {
                    Some(s) => (num(j, run).unwrap(), mi, s, e + 3),
                    None => (num(j, run).unwrap(), mi, 0, e),
                }
            }),
            _ => None,
        };
        if let Some((mut h, mi, s, end)) = hms {
            // macOS puts a narrow no-break space before AM/PM
            let after = name.get(end..).unwrap_or("").trim_start().to_lowercase();
            if after.starts_with("pm") && h < 12 {
                h += 12;
            } else if after.starts_with("am") && h == 12 {
                h = 0;
            }
            if let Some(t) = Stamp::new(y, m, day, h, mi, s) {
                return Some((t, true));
            }
        }
        return Some((date, false));
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum From {
    Exif,
    Video,
    Name,
    Modified,
}
impl From {
    pub fn label(self) -> &'static str {
        match self {
            From::Exif => "the photo's EXIF",
            From::Video => "the video's creation time",
            From::Name => "the filename",
            From::Modified => "the file's modified time",
        }
    }
}

/// When a file was made, and where that came from.
pub fn date_of(path: &Path) -> Result<(Stamp, From)> {
    let modified = Stamp::of(std::fs::metadata(path).and_then(|m| m.modified()).with_context(|| path.display().to_string())?);
    let kind = MediaKind::of(path);
    if matches!(kind, None | Some(MediaKind::Image)) {
        if let Some(s) = exif_date(path) {
            return Ok((s, From::Exif));
        }
    } else if let Some(s) = video_date(path) {
        return Ok((s, From::Video));
    }
    let name = path.file_name().map_or(String::new(), |n| n.to_string_lossy().to_string());
    Ok(match name_date(&name) {
        Some((s, true)) => (s, From::Name),
        // a day without a time: the modified time's, if it's that day
        Some((s, false)) => (if modified.ymd() == s.ymd() { modified } else { s }, From::Name),
        None => (modified, From::Modified),
    })
}

/// A quick date for the Insert panel: the one in the name, else the modified time.
pub fn quick_date(name: &str, modified: Option<SystemTime>) -> Stamp {
    name_date(name).map(|d| d.0).or(modified.map(Stamp::of)).unwrap_or(Stamp(0))
}

// ------------------------------------------------------------------ copying

/// What identifies a file's contents: its size, and a hash of the start, middle and end (all of it up to 12 MB).
fn fingerprint(path: &Path) -> Result<String> {
    use std::hash::Hasher;
    const PART: u64 = 4 << 20;
    let mut f = std::fs::File::open(path)?;
    let n = f.metadata()?.len();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let mut buf = vec![];
    let spans = if n <= 3 * PART { vec![(0, n)] } else { vec![(0, PART), (n / 2, PART), (n - PART, PART)] };
    for (at, len) in spans {
        f.seek(SeekFrom::Start(at))?;
        buf.clear();
        (&mut f).take(len).read_to_end(&mut buf)?;
        h.write(&buf);
    }
    Ok(format!("{n}-{:016x}", h.finish()))
}

/// What was brought in before (contents -> file in the project), so running it again only adds what's new.
const SEEN: &str = "assets/.ingested.json";

#[derive(Default, Debug)]
pub struct Report {
    /// (original, new file relative to the project, date source)
    pub added: Vec<(PathBuf, String, From)>,
    /// (original, the file it's the same as)
    pub same: Vec<(PathBuf, String)>,
    /// (original, why)
    pub skipped: Vec<(PathBuf, String)>,
}

fn walk(p: &Path, out: &mut Vec<PathBuf>) {
    if p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')) {
        return;
    }
    if p.is_dir() {
        let mut v: Vec<PathBuf> = std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).collect();
        v.sort();
        v.iter().for_each(|c| walk(c, out));
    } else {
        out.push(p.to_path_buf());
    }
}

fn free_bytes(dir: &Path) -> Option<u64> {
    let o = std::process::Command::new("df").arg("-Pk").arg(dir).output().ok()?;
    String::from_utf8_lossy(&o.stdout).lines().nth(1)?.split_whitespace().nth(3)?.parse::<u64>().ok().map(|k| k * 1024)
}

/// Copy the media in `src` (a file or folder, subfolders too) into the project at `root`.
pub fn ingest(src: &Path, root: &Path, dry: bool, progress: impl Fn(usize, usize) + Sync) -> Result<Report> {
    use rayon::prelude::*;
    let src = std::fs::canonicalize(src).with_context(|| src.display().to_string())?;
    let root = std::fs::canonicalize(root).with_context(|| root.display().to_string())?;
    if root.join("assets").starts_with(&src) || src.starts_with(root.join("assets")) {
        bail!("{} is inside the project (or the project is inside it)", src.display());
    }
    let mut files = vec![];
    walk(&src, &mut files);
    let mut r = Report::default();
    files.retain(|f| {
        let ok = cut::importable(f);
        if !ok {
            r.skipped.push((f.clone(), "not a photo, video or sound it can use".into()));
        }
        ok
    });

    let n = files.len();
    let done = std::sync::atomic::AtomicUsize::new(0);
    let step = || progress(done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1, 2 * n);
    let looked: Vec<(PathBuf, Result<(Stamp, From, String, Option<&'static str>)>)> = files
        .into_par_iter()
        .map(|f| {
            let v = date_of(&f).and_then(|(s, from)| Ok((s, from, fingerprint(&f)?, cut::photo_ext(&f))));
            step();
            (f, v)
        })
        .collect();

    // names are given out in date order, one at a time, so nothing collides
    let mut seen: BTreeMap<String, String> = std::fs::read(root.join(SEEN)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    seen.retain(|_, rel| root.join(rel).is_file());
    let mut todo: Vec<(PathBuf, Option<&str>, From, String, String)> = vec![];
    let mut ok: Vec<_> = vec![];
    for (f, v) in looked {
        match v {
            Ok((s, from, print, to)) => ok.push((s, f, from, print, to)),
            Err(e) => r.skipped.push((f, format!("{e:#}"))),
        }
    }
    ok.sort();
    let mut taken: HashSet<String> = HashSet::new();
    let mut now: HashMap<String, String> = HashMap::new();
    for (s, f, from, print, to) in ok {
        if let Some(rel) = seen.get(&print).or(now.get(&print)) {
            r.same.push((f, rel.clone()));
            continue;
        }
        let kind = MediaKind::of(&f);
        let dir = match kind {
            Some(MediaKind::Video) => "assets/footage",
            Some(MediaKind::Audio) => "assets/music",
            _ => "assets/images",
        };
        let ext = to.map(String::from).unwrap_or_else(|| f.extension().map_or(String::new(), |e| e.to_string_lossy().to_lowercase()));
        let stem = f.file_stem().map_or(String::new(), |n| n.to_string_lossy().to_string());
        let mut rel = String::new();
        for i in 1.. {
            let tail = if i == 1 { String::new() } else { format!("_{i}") };
            rel = format!("{dir}/{}_{stem}{tail}.{ext}", s.prefix());
            // (Mac disks don't tell A from a)
            if !taken.contains(&rel.to_lowercase()) && !root.join(&rel).exists() {
                break;
            }
        }
        taken.insert(rel.to_lowercase());
        now.insert(print.clone(), rel.clone());
        todo.push((f, to, from, print, rel));
    }

    // copies on the same disk share their storage; from anywhere else they need the room
    #[cfg(unix)]
    if !dry {
        use std::os::unix::fs::MetadataExt;
        let dev = |p: &Path| std::fs::metadata(p).map(|m| m.dev()).ok();
        let need: u64 = todo.iter().filter(|t| dev(&t.0) != dev(&root)).filter_map(|t| std::fs::metadata(&t.0).ok()).map(|m| m.len()).sum();
        if let Some(free) = free_bytes(&root).filter(|f| need + (2 << 30) > *f) {
            if need > 0 {
                bail!("not enough room: this needs {} and the disk has {} free (2 GB is kept clear)", crate::library::human_size(need), crate::library::human_size(free));
            }
        }
    }

    let made: Vec<Result<()>> = todo
        .par_iter()
        .map(|(f, to, _, _, rel)| {
            let v = if dry { Ok(()) } else { bring(f, &root.join(rel), *to) };
            step();
            v
        })
        .collect();
    for ((f, _, from, print, rel), v) in todo.into_iter().zip(made) {
        match v {
            Ok(()) => {
                seen.insert(print, rel.clone());
                r.added.push((f, rel, from));
            }
            Err(e) => r.skipped.push((f, format!("{e:#}"))),
        }
    }
    if !dry && !r.added.is_empty() {
        std::fs::write(root.join(SEEN), serde_json::to_string_pretty(&seen)?)?;
    }
    Ok(r)
}

/// Copy a file (a photo the renderer can't read as is, like HEIC, is converted), keeping its modified time.
fn bring(src: &Path, out: &Path, to: Option<&str>) -> Result<()> {
    std::fs::create_dir_all(out.parent().unwrap())?;
    // under another name until it's whole, so a stopped import leaves no half files
    let part = out.with_file_name(format!(".part-{}", out.file_name().unwrap().to_string_lossy()));
    let r = (|| {
        if let Some(to) = to {
            cut::sips(src, &part, to)?;
        } else {
            std::fs::copy(src, &part)?;
        }
        if MediaKind::of(src) == Some(MediaKind::Image) || to.is_some() {
            probe::image_size(&part).context("can't read this photo")?;
        }
        let f = std::fs::File::options().write(true).open(&part)?;
        f.set_modified(std::fs::metadata(src)?.modified().unwrap_or(UNIX_EPOCH + Duration::ZERO))?;
        std::fs::rename(&part, out)?;
        Ok(())
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> String {
        let (t, z) = parse_time(s).unwrap();
        to_eastern((t, z)).prefix()
    }

    #[test]
    fn eastern_time() {
        assert_eq!(at("2026-07-17T19:30:12.000000Z"), "2026-07-17_1530");
        assert_eq!(at("2026-12-24T03:05:00Z"), "2026-12-23_2205");
        // the hours around both clock changes in 2026 (March 8, November 1)
        assert_eq!(at("2026-03-08T06:59:59Z"), "2026-03-08_0159");
        assert_eq!(at("2026-03-08T07:00:00Z"), "2026-03-08_0300");
        assert_eq!(at("2026-11-01T05:59:59Z"), "2026-11-01_0159");
        assert_eq!(at("2026-11-01T06:00:00Z"), "2026-11-01_0100");
        // Lisbon in summer; no zone given
        assert_eq!(at("2026-07-17T20:30:00+0100"), "2026-07-17_1530");
        assert_eq!(at("2026:07:17 15:30:00"), "2026-07-17_1530");
        assert_eq!(at("2027-01-01T04:59:00Z"), "2026-12-31_2359");
        assert_eq!(Stamp::new(2026, 2, 29, 0, 0, 0), None);
        assert!(parse_time("1904-01-01T00:00:00Z").is_none() && parse_time("0000:00:00 00:00:00").is_none());
    }

    #[test]
    fn dates_in_names() {
        let n = |s: &str| name_date(s).map(|(t, time)| (t.prefix(), time));
        let y = |s: &str, t| Some((s.to_string(), t));
        assert_eq!(n("Screenshot 2026-07-17 at 3.30.12\u{202f}PM.png"), y("2026-07-17_1530", true));
        assert_eq!(n("Screenshot 2026-07-17 at 12.05.00 AM.png"), y("2026-07-17_0005", true));
        assert_eq!(n("Screen Recording 2026-07-17 at 15.30.12.mov"), y("2026-07-17_1530", true));
        assert_eq!(n("IMG_20260717_153012.jpg"), y("2026-07-17_1530", true));
        assert_eq!(n("2026-07-17_1530_dinner.jpg"), y("2026-07-17_1530", true));
        assert_eq!(n("IMG-20260717-WA0001.jpg"), y("2026-07-17_0000", false));
        assert_eq!(n("trip 2026-07-17.jpg"), y("2026-07-17_0000", false));
        for s in ["IMG_2041.HEIC", "1721234567890.jpg", "20261399.jpg", "photo 2026.jpg", "1920260717.jpg"] {
            assert_eq!(n(s), None, "{s}");
        }
    }

    #[test]
    fn copies_by_date_once() {
        let d = std::env::temp_dir().join(format!("cutout-ingest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let (src, root) = (d.join("phone/sub"), d.join("project"));
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        let photo = |name: &str, c: u8| image::RgbImage::from_pixel(4, 4, image::Rgb([c; 3])).save(src.join(name)).unwrap();
        photo("Screenshot 2026-07-17 at 3.30.12 PM.png", 1);
        photo("copy of it.png", 1);
        photo("IMG_20260102_030405.png", 2);
        photo("plain.png", 3);
        let noon = UNIX_EPOCH + Duration::from_secs(1_772_000_000); // 2026-02-25 06:13:20 UTC
        std::fs::File::options().write(true).open(src.join("plain.png")).unwrap().set_modified(noon).unwrap();
        std::fs::write(src.join("notes.txt"), "x").unwrap();
        // EXIF: big-endian TIFF, IFD0 -> Exif IFD -> DateTimeOriginal + offset, in a JPEG's APP1
        let mut t = b"MM\0*\0\0\0\x08".to_vec();
        t.extend(b"\0\x01\x87\x69\0\x04\0\0\0\x01\0\0\0\x1a\0\0\0\0");
        t.extend(b"\0\x02\x90\x03\0\x02\0\0\0\x14\0\0\0\x38\x90\x11\0\x02\0\0\0\x07\0\0\0\x4c\0\0\0\0");
        t.extend(b"2026:05:01 21:00:00\0+01:00\0");
        let mut j = vec![];
        image::codecs::jpeg::JpegEncoder::new(&mut j).encode_image(&image::RgbImage::new(4, 4)).unwrap();
        let mut app1 = vec![0xff, 0xe1, 0, (t.len() + 8) as u8];
        app1.extend(b"Exif\0\0");
        app1.extend(&t);
        j.splice(2..2, app1);
        std::fs::write(src.join("IMG_1.jpg"), &j).unwrap();

        let r = ingest(&d.join("phone"), &root, false, |_, _| {}).unwrap();
        let got: Vec<(&str, From)> = r.added.iter().map(|a| (a.1.as_str(), a.2)).collect();
        assert_eq!(
            got,
            [
                ("assets/images/2026-01-02_0304_IMG_20260102_030405.png", From::Name),
                ("assets/images/2026-02-25_0113_plain.png", From::Modified),
                ("assets/images/2026-05-01_1600_IMG_1.jpg", From::Exif),
                ("assets/images/2026-07-17_1530_Screenshot 2026-07-17 at 3.30.12 PM.png", From::Name),
            ]
        );
        assert_eq!((r.same.len(), r.skipped.len()), (1, 1));
        assert!(r.added.iter().all(|a| root.join(&a.1).is_file()));
        assert_eq!(std::fs::read(src.join("IMG_1.jpg")).unwrap(), j);
        // again: nothing new
        let r = ingest(&d.join("phone"), &root, false, |_, _| {}).unwrap();
        assert_eq!((r.added.len(), r.same.len()), (0, 5));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
