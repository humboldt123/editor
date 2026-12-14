//! CPU and GPU backends must draw the same pixels (within a small tolerance).
//! Needs a GPU: `cargo test -p cutout-core --features gpu --release`.
//! Skips (passes with a note) when no adapter is available, e.g. in the cloud sandbox.
#![cfg(feature = "gpu")]

use cutout_core::{gpu::Gpu, plan, scene, Assets, Backend, Scene};
use std::path::Path;

fn test_scene() -> Option<(std::path::PathBuf, Scene)> {
    // the test scene and its images live in the reels repo
    let path = std::env::var("CUTOUT_TEST_SCENE").map(std::path::PathBuf::from).unwrap_or_else(|_| {
        Path::new(&std::env::var("HOME").unwrap_or_default()).join("Documents/Editing/Reels/scripts/cutout/scenes/subliminal_teacher.json")
    });
    if !path.exists() {
        eprintln!("no test scene at {} (set CUTOUT_TEST_SCENE): skipping", path.display());
        return None;
    }
    let scene = Scene::load(&path).unwrap();
    Some((path, scene))
}

#[test]
fn cpu_and_gpu_agree_on_teacher() {
    let Some((path, mut scene)) = test_scene() else { return };
    // grade every other layer so the color maths is compared too
    for (i, l) in scene.layers.iter_mut().enumerate().filter(|(i, _)| i % 2 == 1) {
        let mut g = cutout_core::scene::Grade::default();
        g.tint = cutout_core::Track::constant(0.35);
        g.saturation = cutout_core::Track::constant(if i % 4 == 1 { 0.2 } else { 1.6 });
        g.contrast = cutout_core::Track::constant(1.2);
        l.grade = Some(g);
    }
    compare(&path, &scene, &[(0.3, 1.0), (1.0, 0.5), (3.3, 1.0), (5.9, 1.0), (6.5, 0.5)], "teacher");
}

/// Shapes, gradients, blend modes, glow, keyed shadows and non-uniform scale
/// on top of the teacher scene.
#[test]
fn cpu_and_gpu_agree_on_shapes_and_blends() {
    let Some((path, mut scene)) = test_scene() else { return };
    let extra = r#"[
      {"id":"grad bar","type":"solid","color":[0,0,0,255],"size":[1080,600],"fill":{"linear":{"from":[0,0],"to":[0,600],"stops":[[0,[8,7,6,230]],[1,[8,7,6,0]]]}},"transform":{"position":[540,300]}},
      {"id":"spot","type":"solid","color":[0,0,0,255],"size":[1080,1920],"fill":{"radial":{"center":[600,900],"radius":[300,420],"stops":[[0,[0,0,0,0]],[0.6,[0,0,0,0]],[1,[0,0,0,234]]]}},"transform":{"position":[540,960],"opacity":0.8}},
      {"id":"dial","type":"shape","path":"ellipse","size":[260,260],"fill":[242,234,214,255],"stroke":[24,20,16,255],"stroke_width":6,"transform":{"position":[800,900]},"sticker":{},"shadow":{"dx":[{"t":0,"v":4},{"t":6,"v":30}],"dy":12,"alpha":0.5}},
      {"id":"needle","type":"shape","path":"line","points":[[130,130],[{"t":0,"v":[40,200]},{"t":6,"v":[220,60]}]],"stroke":[170,30,20,255],"stroke_width":7,"cap":"round","size":[260,260],"transform":{"position":[800,900]}},
      {"id":"tick","type":"shape","path":"polyline","points":[[0,50],[35,85],[100,0]],"stroke":[40,200,90,255],"stroke_width":14,"cap":"round","join":"round","trim":[{"t":0,"v":0},{"t":4,"v":1}],"transform":{"position":[300,500],"scale":[1.6,0.8]},"glow":{"color":[255,220,120],"radius":12,"alpha":[{"t":0,"v":0.5},{"t":6,"v":2.5}]}},
      {"id":"cable","type":"shape","path":"cubic","points":[[0,0],[200,300],[400,-100],[600,200]],"stroke":[30,30,30,255],"stroke_width":9,"transform":{"position":[540,1400]}},
      {"id":"star","type":"shape","path":"polygon","points":[[60,0],[74,46],[120,46],[83,74],[97,120],[60,92],[23,120],[37,74],[0,46],[46,46]],"fill":{"radial":{"center":[60,60],"radius":60,"stops":[[0,[255,253,232,255]],[1,[255,200,60,255]]]}},"transform":{"position":[200,1200],"rotation":12}},
      {"id":"scrim","type":"shape","path":"ellipse","size":[660,360],"fill":[10,8,6,150],"blur":30,"transform":{"position":[540,340]}},
      {"id":"mul","type":"shape","path":"rect","size":[500,120],"radius":20,"fill":[255,226,64,255],"blend":"multiply","transform":{"position":[540,700],"rotation":-4}},
      {"id":"add","type":"solid","color":[200,80,20,255],"size":[400,400],"radius":200,"blend":"add","transform":{"position":[300,1000],"opacity":0.7}},
      {"id":"screen","type":"shape","path":"ellipse","size":[400,300],"fill":[40,120,255,200],"blend":"screen","transform":{"position":[780,1250]}},
      {"id":"diff","type":"text","text":"INVERTED","size":140,"color":[255,255,255,255],"blend":"difference","transform":{"position":[540,1650]}}
    ]"#;
    let mut v: Vec<cutout_core::Layer> = serde_json::from_str(extra).unwrap();
    // a scaled, graded blended layer too
    v[8].grade = Some(cutout_core::scene::Grade { tint: cutout_core::Track::constant(0.3), ..Default::default() });
    scene.layers.extend(v);
    scene.layers.iter_mut().for_each(|l| l.t_out = None);
    compare(&path, &scene, &[(1.0, 1.0), (3.3, 0.5), (5.9, 1.0)], "shapes");
}

fn compare(path: &Path, scene: &Scene, times: &[(f32, f32)], name: &str) {
    let mut assets = Assets::new(scene::find_root(path));
    let Ok(mut gpu) = Gpu::headless() else {
        eprintln!("no GPU adapter: skipping the CPU/GPU comparison");
        return;
    };
    let mut cpu = cutout_core::cpu::Cpu;
    for &(t, res) in times {
        let mut errs = vec![];
        let p = plan::build(scene, &mut assets, t, res, &mut errs);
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
        eprintln!("{name} t={t} res={res}: mean |diff| {mean:.3}, max {max}, {:.4}% of channels differ by more than 4", over4 * 100.0);
        if std::env::var("CUTOUT_DUMP").is_ok() {
            a.save(format!("/tmp/cutout_cpu_{name}_{t}.png")).unwrap();
            b.save(format!("/tmp/cutout_gpu_{name}_{t}.png")).unwrap();
        }
        assert!(mean < 0.25, "mean diff {mean}");
        assert!(max <= 6 && over4 < 0.0005, "max diff {max}; {over4} of channels differ by more than 4 levels");
    }
}
