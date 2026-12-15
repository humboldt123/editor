//! Per-stage timers for `CUTOUT_PROFILE=1`: wall time summed over the run,
//! printed by `cutout render` at the end. Off (one relaxed load) otherwise.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

#[derive(Clone, Copy, Debug)]
pub enum Stage {
    /// Building the frame plan (includes the stages nested below).
    Plan,
    /// Waiting on ffmpeg for video frames (inside plan).
    Decode,
    /// Rasterizing / padding / mipping layer textures (inside plan).
    TexBuild,
    /// Comps drawn on the CPU (sticker/shadow comps inside plan; all comps on the CPU backend).
    CompCpu,
    /// Compositing the frame (CPU draw, or GPU draw + readback).
    Draw,
    /// RGBA -> RGB and the copy into the encoder pipe.
    Write,
    /// The plan thread waiting for prefetched video frames.
    VideoWait,
}

const N: usize = 7;
static ACC: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static COUNT: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];

pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("CUTOUT_PROFILE").is_some_and(|v| v != "0"))
}

pub fn add(s: Stage, ns: u64) {
    ACC[s as usize].fetch_add(ns, Ordering::Relaxed);
    COUNT[s as usize].fetch_add(1, Ordering::Relaxed);
}

/// Run f, adding its wall time to `s` when profiling.
#[inline]
pub fn time<R>(s: Stage, f: impl FnOnce() -> R) -> R {
    if !on() {
        return f();
    }
    let t0 = Instant::now();
    let r = f();
    add(s, t0.elapsed().as_nanos() as u64);
    r
}

/// Texture build time by what was built ("kind layer-id"), for the report's top list.
pub fn add_named(name: &str, ns: u64) {
    let mut m = static_named().lock().unwrap();
    let e = m.entry(name.to_string()).or_default();
    e.0 += ns;
    e.1 += 1;
}

fn static_named() -> &'static std::sync::Mutex<std::collections::HashMap<String, (u64, u64)>> {
    static M: OnceLock<std::sync::Mutex<std::collections::HashMap<String, (u64, u64)>>> = OnceLock::new();
    M.get_or_init(Default::default)
}

/// Time a texture build under `name` (and the TexBuild stage).
#[inline]
pub fn tex<R>(name: impl FnOnce() -> String, f: impl FnOnce() -> R) -> R {
    if !on() {
        return f();
    }
    let t0 = Instant::now();
    let r = f();
    let ns = t0.elapsed().as_nanos() as u64;
    add(Stage::TexBuild, ns);
    add_named(&name(), ns);
    r
}

/// "stage: x ms/frame (calls)" for every stage that ran, over `frames` frames.
pub fn report(frames: usize) -> String {
    let names = ["plan", "decode", "tex build", "comp (cpu)", "draw", "write", "video wait"];
    let mut out = vec![];
    for (i, n) in names.iter().enumerate() {
        let c = COUNT[i].load(Ordering::Relaxed);
        if c == 0 {
            continue;
        }
        let ms = ACC[i].load(Ordering::Relaxed) as f64 / 1e6;
        out.push(format!("{n:<12} {:7.2} ms/frame ({c} calls)", ms / frames.max(1) as f64));
    }
    let named = static_named().lock().unwrap();
    let mut v: Vec<_> = named.iter().collect();
    v.sort_by(|a, b| b.1 .0.cmp(&a.1 .0));
    for (k, (ns, c)) in v.into_iter().take(8) {
        out.push(format!("    {:7.2} ms/frame ({c} builds) {k}", *ns as f64 / 1e6 / frames.max(1) as f64));
    }
    out.join("\n")
}

/// `report`, then start over (the editor logs one per second of playback).
pub fn take_report(frames: usize) -> String {
    let r = report(frames);
    for i in 0..N {
        ACC[i].store(0, Ordering::Relaxed);
        COUNT[i].store(0, Ordering::Relaxed);
    }
    static_named().lock().unwrap().clear();
    r
}
