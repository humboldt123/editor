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
    compare(&scene, &mut assets, &mut gpu, &[(0.3, 1.0), (1.0, 0.5), (3.3, 1.0), (5.9, 1.0), (6.5, 0.5)], "");
    // turn every third layer in 3D (yaw + pitch, edge shade) and highlight the
    // image layers, so the homography path and the marks are compared too
    let mut s3 = scene.clone();
    for (i, l) in s3.layers.iter_mut().enumerate() {
        if i % 3 == 0 {
            l.transform.yaw = cutout_core::Track::constant(if i % 2 == 0 { 38.0 } else { -61.0 });
            l.transform.pitch = cutout_core::Track::constant(if i % 2 == 0 { -14.0 } else { 9.0 });
            l.perspective = 1600.0;
        }
        if let cutout_core::LayerKind::Image(im) = &mut l.kind {
            let b = |x: f32, y: f32| [x, y, 220.0, 40.0];
            let mut m = cutout_core::marks::Mark::new(vec![b(20.0, 30.0), b(10.0, 80.0), b(30.0, 130.0)]);
            m.progress = cutout_core::Track::constant(0.7);
            im.marks.push(m);
        }
    }
    compare(&s3, &mut assets, &mut gpu, &[(0.3, 1.0), (3.3, 0.5), (5.9, 1.0)], "3d_");
}

fn compare(scene: &Scene, assets: &mut Assets, gpu: &mut Gpu, times: &[(f32, f32)], tag: &str) {
    let mut cpu = cutout_core::cpu::Cpu;
    for &(t, res) in times {
        let mut errs = vec![];
        let p = plan::build(scene, assets, t, res, &mut errs);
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
        eprintln!("{tag}t={t} res={res}: {} draws ({} in 3D), mean |diff| {mean:.3}, max {max}, {:.4}% of channels differ by more than 4", p.items.len(), p.items.iter().filter(|i| i.h.is_some()).count(), over4 * 100.0);
        if std::env::var("CUTOUT_DUMP").is_ok() {
            a.save(format!("/tmp/cutout_cpu_{tag}{t}.png")).unwrap();
            b.save(format!("/tmp/cutout_gpu_{tag}{t}.png")).unwrap();
        }
        assert!(tag.is_empty() || p.items.iter().any(|i| i.h.is_some()), "no 3D layer drawn at t={t}");
        assert!(mean < 0.25, "mean diff {mean}");
        assert!(max <= 6 && over4 < 0.0005, "max diff {max}; {over4} of channels differ by more than 4 levels");
    }
}
