//! CPU and GPU backends must draw the same pixels (within a small tolerance).
//! Needs a GPU: `cargo test -p cutout-core --features gpu --release`.
//! Skips (passes with a note) when no adapter is available, e.g. in the cloud sandbox.
#![cfg(feature = "gpu")]

use cutout_core::{gpu::Gpu, plan, scene, Assets, Backend, Scene};
use std::path::Path;

#[test]
fn cpu_and_gpu_agree_on_teacher() {
    // the test scene and its images live in the reels repo
    let path = std::env::var("CUTOUT_TEST_SCENE").map(std::path::PathBuf::from).unwrap_or_else(|_| {
        Path::new(&std::env::var("HOME").unwrap_or_default()).join("Documents/Editing/Reels/scripts/cutout/scenes/subliminal_teacher.json")
    });
    if !path.exists() {
        eprintln!("no test scene at {} (set CUTOUT_TEST_SCENE): skipping", path.display());
        return;
    }
    let mut scene = Scene::load(&path).unwrap();
    // grade every other layer so the color maths is compared too
    for (i, l) in scene.layers.iter_mut().enumerate().filter(|(i, _)| i % 2 == 1) {
        let mut g = cutout_core::scene::Grade::default();
        g.tint = cutout_core::Track::constant(0.35);
        g.saturation = cutout_core::Track::constant(if i % 4 == 1 { 0.2 } else { 1.6 });
        g.contrast = cutout_core::Track::constant(1.2);
        l.grade = Some(g);
    }
    let mut assets = Assets::new(scene::find_root(&path));
    let Ok(mut gpu) = Gpu::headless() else {
        eprintln!("no GPU adapter: skipping the CPU/GPU comparison");
        return;
    };
    let mut cpu = cutout_core::cpu::Cpu;
    for (t, res) in [(0.3, 1.0), (1.0, 0.5), (3.3, 1.0), (5.9, 1.0), (6.5, 0.5)] {
        let mut errs = vec![];
        let p = plan::build(&scene, &mut assets, t, res, &mut errs);
        assert!(errs.is_empty(), "{errs:?}");
        let a = cpu.render(&p).unwrap();
        let b = gpu.render(&p).unwrap();
        assert_eq!(a.dimensions(), b.dimensions());
        let mut hist = [0usize; 256];
        let mut sum = 0u64;
        for (x, y) in a.as_raw().iter().zip(b.as_raw()) {
            let d = (*x as i32 - *y as i32).unsigned_abs() as usize;
            hist[d] += 1;
            sum += d as u64;
        }
        let n = a.as_raw().len();
        let mean = sum as f64 / n as f64;
        let over4 = hist[5..].iter().sum::<usize>() as f64 / n as f64;
        let max = hist.iter().rposition(|&c| c > 0).unwrap();
        eprintln!("t={t} res={res}: mean |diff| {mean:.3}, max {max}, {:.4}% of channels differ by more than 4", over4 * 100.0);
        if std::env::var("CUTOUT_DUMP").is_ok() {
            a.save(format!("/tmp/cutout_cpu_{t}.png")).unwrap();
            b.save(format!("/tmp/cutout_gpu_{t}.png")).unwrap();
        }
        assert!(mean < 0.25, "mean diff {mean}");
        assert!(max <= 6 && over4 < 0.0005, "max diff {max}; {over4} of channels differ by more than 4 levels");
    }
}

/// Comps (nested, rotated, with a sticker, mirrored past their edges) draw the
/// same on both backends, and a scene that includes itself is refused.
#[test]
fn cpu_and_gpu_agree_on_comps() {
    let path = std::env::var("CUTOUT_TEST_SCENE").map(std::path::PathBuf::from).unwrap_or_else(|_| {
        Path::new(&std::env::var("HOME").unwrap_or_default()).join("Documents/Editing/Reels/scripts/cutout/scenes/subliminal_teacher.json")
    });
    if !path.exists() {
        eprintln!("no test scene at {} (set CUTOUT_TEST_SCENE): skipping", path.display());
        return;
    }
    let dir = std::env::temp_dir().join(format!("cutout_comp_test_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let teacher = path.display().to_string();
    let inner = dir.join("inner.json");
    let me = dir.join("self.json");
    std::fs::write(&inner, format!(r#"{{"duration":4,"background":[30,60,90,255],"layers":[{{"id":"t","type":"comp","path":"{teacher}","start":1,"speed":1.5,"transform":{{"position":[540,960],"scale":0.7,"rotation":-8}}}}]}}"#)).unwrap();
    std::fs::write(&me, format!(r#"{{"duration":2,"layers":[{{"id":"me","type":"comp","path":"{}"}}]}}"#, me.display())).unwrap();
    let mut scene = Scene::load(&path).unwrap();
    let extra: Vec<cutout_core::Layer> = serde_json::from_str(&format!(
        r#"[
        {{"id":"half","type":"comp","path":"{teacher}","transform":{{"position":[380,700],"scale":0.5,"rotation":12}}}},
        {{"id":"mirror","type":"comp","path":"{}","edge":"reflect","transform":{{"position":[700,1300],"scale":0.35}},"grade":{{"saturation":0.3}}}},
        {{"id":"sticker","type":"comp","path":"{teacher}","sticker":{{"width":10}},"shadow":{{"dx":12,"dy":15,"alpha":0.42}},"transform":{{"position":[800,500],"scale":0.25,"rotation":-5}}}}
        ]"#,
        inner.display()
    ))
    .unwrap();
    // the mirrored comp sits under the other two
    let n = scene.layers.len() as u32;
    for (k, mut l) in extra.into_iter().enumerate() {
        l.track = Some(n + k as u32);
        scene.layers.push(l);
    }
    let root = scene::find_root(&path);
    let mut assets = Assets::new(root.clone());
    let Ok(mut gpu) = Gpu::headless() else {
        eprintln!("no GPU adapter: skipping the CPU/GPU comparison");
        return;
    };
    let mut cpu = cutout_core::cpu::Cpu;
    for (t, res) in [(0.5, 0.5), (2.0, 1.0), (3.4, 0.5)] {
        let mut errs = vec![];
        let p = plan::build(&scene, &mut assets, t, res, &mut errs);
        assert!(errs.is_empty(), "{errs:?}");
        assert_eq!(p.items.iter().filter(|it| it.comp.is_some()).count(), 2);
        let a = cpu.render(&p).unwrap();
        // twice on the GPU: the second frame reuses the cached comp pictures
        let b = gpu.render(&p).unwrap();
        let b2 = gpu.render(&p).unwrap();
        assert_eq!(b.as_raw(), b2.as_raw());
        let mut hist = [0usize; 256];
        let mut sum = 0u64;
        for (x, y) in a.as_raw().iter().zip(b.as_raw()) {
            let d = (*x as i32 - *y as i32).unsigned_abs() as usize;
            hist[d] += 1;
            sum += d as u64;
        }
        let n = a.as_raw().len();
        let mean = sum as f64 / n as f64;
        let over4 = hist[5..].iter().sum::<usize>() as f64 / n as f64;
        let max = hist.iter().rposition(|&c| c > 0).unwrap();
        eprintln!("comps t={t} res={res}: mean |diff| {mean:.3}, max {max}, {:.4}% of channels differ by more than 4", over4 * 100.0);
        if std::env::var("CUTOUT_DUMP").is_ok() {
            a.save(format!("/tmp/cutout_comp_cpu_{t}.png")).unwrap();
            b.save(format!("/tmp/cutout_comp_gpu_{t}.png")).unwrap();
        }
        assert!(mean < 0.25, "mean diff {mean}");
        // a few pixels right on a mirror seam (where float rounding of the inverse
        // map lands on either side of the fold) can differ by up to ~15 levels
        assert!(max <= 16 && over4 < 0.0001, "max diff {max}; {over4} of channels differ by more than 4 levels");
    }
    // a scene that includes itself: an error, not a hang
    let selfish = Scene::load(&me).unwrap();
    let mut a2 = Assets::new(root);
    let mut errs = vec![];
    plan::build(&selfish, &mut a2, 0.5, 0.25, &mut errs);
    assert!(errs.iter().any(|e| e.contains("includes itself")), "{errs:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
