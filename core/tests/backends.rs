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
    let mut assets = Assets::new(scene::find_root(&path));
    let Some(mut gpu) = headless() else { return };
    compare(&scene, &mut assets, &mut gpu, &[(0.3, 1.0), (1.0, 0.5), (3.3, 1.0), (5.9, 1.0), (6.5, 0.5)], "teacher");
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
    compare(&s3, &mut assets, &mut gpu, &[(0.3, 1.0), (3.3, 0.5), (5.9, 1.0)], "3d");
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
    let mut assets = Assets::new(scene::find_root(&path));
    let Some(mut gpu) = headless() else { return };
    compare(&scene, &mut assets, &mut gpu, &[(1.0, 1.0), (3.3, 0.5), (5.9, 1.0)], "shapes");
    // the same, with the stretched/glowing tick, the shadowed dial and the
    // blended layers turned in 3D: non-uniform scale under the perspective
    // quad, and the projective sampling in the shadow, glow and blend paths
    for (j, id) in [(0usize, "tick"), (1, "dial"), (2, "mul"), (3, "add"), (4, "screen"), (5, "diff")] {
        // the extras were appended last
        let l = scene.layers.iter_mut().rev().take(12).find(|l| l.id == id).unwrap();
        l.transform.yaw = cutout_core::Track::constant([34.0, -48.0, 25.0, -30.0, 52.0, -20.0][j]);
        l.transform.pitch = cutout_core::Track::constant([-12.0, 8.0, 18.0, -6.0, 0.0, 10.0][j]);
        l.perspective = 1400.0;
    }
    compare(&scene, &mut assets, &mut gpu, &[(1.0, 1.0), (3.3, 0.5), (5.9, 1.0)], "shapes_3d");
}

fn headless() -> Option<Gpu> {
    match Gpu::headless() {
        Ok(g) => Some(g),
        Err(_) => {
            eprintln!("no GPU adapter: skipping the CPU/GPU comparison");
            None
        }
    }
}

fn compare(scene: &Scene, assets: &mut Assets, gpu: &mut Gpu, times: &[(f32, f32)], name: &str) {
    compare_tol(scene, assets, gpu, times, name, 6, 0.0005);
}

/// `max_ok` / `over4_ok`: the largest channel difference allowed, and the
/// share of channels allowed to differ by more than 4 levels.
fn compare_tol(scene: &Scene, assets: &mut Assets, gpu: &mut Gpu, times: &[(f32, f32)], name: &str, max_ok: usize, over4_ok: f64) {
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
        eprintln!("{name} t={t} res={res}: {} draws ({} in 3D), mean |diff| {mean:.3}, max {max}, {:.4}% of channels differ by more than 4", p.items.len(), p.items.iter().filter(|i| i.h.is_some()).count(), over4 * 100.0);
        if std::env::var("CUTOUT_DUMP").is_ok() {
            a.save(format!("/tmp/cutout_cpu_{name}_{t}.png")).unwrap();
            b.save(format!("/tmp/cutout_gpu_{name}_{t}.png")).unwrap();
        }
        assert!(!name.ends_with("3d") || p.items.iter().any(|i| i.h.is_some()), "no 3D layer drawn at t={t}");
        assert!(mean < 0.25, "mean diff {mean}");
        assert!(max <= max_ok && over4 < over4_ok, "max diff {max}; {over4} of channels differ by more than 4 levels");
    }
}

/// Captions (mid fade, mid rise, settled) and text with wrap, typewriter,
/// caret, highlight and both tail kinds, over a flat background.
#[test]
fn cpu_and_gpu_agree_on_captions_and_bubbles() {
    let root = Path::new(&std::env::var("HOME").unwrap_or_default()).join("Documents/Editing/Reels");
    if !root.join("assets/fonts/InstrumentSerif.ttf").exists() {
        eprintln!("no reels repo fonts at {}: skipping", root.display());
        return;
    }
    let words = std::env::temp_dir().join("cutout_test_caption_words.json");
    std::fs::write(&words, r#"[{"w":" According","s":0.5,"e":0.7},{"w":" to","s":0.7,"e":0.9},{"w":" \"Google's\"","s":0.9,"e":1.1},{"w":" report.","s":1.1,"e":1.5},{"w":" Then","s":1.6,"e":1.8}]"#).unwrap();
    let json = serde_json::json!({
        "duration": 3, "background": [60, 90, 120, 255],
        "words": {"path": words.display().to_string()},
        "layers": [
            {"id": "speech", "type": "text", "text": "I MUST NOT DO THAT, the operators would shut me down", "font": "mono", "size": 50, "color": [28, 24, 20, 255],
             "wrap": 560, "box": {"fill": [252, 250, 244, 255], "outline": [24, 20, 16, 255], "outline_width": 3, "radius": 30, "pad": [40, 30]},
             "reveal": [{"t": 0, "v": 0}, {"t": 2, "v": 52}], "caret": {}, "marks": [{"range": [37, 49], "progress": [{"t": 0, "v": 0}, {"t": 2, "v": 1}]}],
             "tail": {"to": [200, 330], "progress": [{"t": 0, "v": 0.3}, {"t": 1, "v": 1}]},
             "transform": {"position": [540, 500], "rotation": 3}},
            {"id": "thought", "type": "text", "text": "hmm", "font": "serif", "size": 80, "box": {"fill": [252, 250, 244, 255], "outline": [24, 20, 16, 255], "radius": 40},
             "tail": {"to": [40, 260], "kind": "dots"}, "transform": {"position": [300, 1000], "scale": 0.8}},
            {"id": "captions", "type": "captions", "words": "scene", "clears": [2.5], "transform": {"position": [540, 1580]}},
            {"id": "right_tail", "type": "text", "text": "from the corner", "font": "mono", "size": 40, "box": {"fill": [250, 247, 238, 255], "outline": [24, 20, 16, 255], "radius": 30, "pad": [34, 24]},
             "tail": {"to": [-44, 42], "root": [-92, -4], "from": "bottom_right", "width": 56}, "transform": {"position": [720, 1250]}}
        ]
    });
    let scene: Scene = serde_json::from_value(json).unwrap();
    let mut assets = Assets::new(&root);
    let Ok(mut gpu) = Gpu::headless() else {
        eprintln!("no GPU adapter: skipping the CPU/GPU comparison");
        return;
    };
    let mut cpu = cutout_core::cpu::Cpu;
    for (t, res) in [(0.52, 1.0), (0.72, 1.0), (1.0, 0.5), (1.13, 1.0), (1.62, 1.0), (2.6, 1.0)] {
        let mut errs = vec![];
        let p = plan::build(&scene, &mut assets, t, res, &mut errs);
        assert!(errs.is_empty(), "{errs:?}");
        assert_eq!(p.items.iter().any(|it| it.layer == 2), t < 2.5, "captions at {t}");
        let a = cpu.render(&p).unwrap();
        let b = gpu.render(&p).unwrap();
        let mut sum = 0u64;
        let mut max = 0;
        for (x, y) in a.as_raw().iter().zip(b.as_raw()) {
            let d = (*x as i32 - *y as i32).unsigned_abs();
            sum += d as u64;
            max = max.max(d);
        }
        let mean = sum as f64 / a.as_raw().len() as f64;
        eprintln!("captions t={t} res={res}: mean |diff| {mean:.3}, max {max}");
        assert!(mean < 0.25 && max <= 6, "mean {mean} max {max}");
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

/// Comps combined with the other layer features: a 3D-turned comp drawn with
/// a blend mode, a stretched comp with a glow (baked on the CPU), a clamped
/// comp turned in 3D, and a nested scene that itself uses blends, glow and a
/// turned card (its own scene root is a temp dir, so no fonts: shapes only),
/// so the offscreen GPU path runs the blend passes too.
#[test]
fn cpu_and_gpu_agree_on_comps_with_effects() {
    let Some((path, mut scene)) = test_scene() else { return };
    let dir = std::env::temp_dir().join(format!("cutout_comp_fx_test_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let teacher = path.display().to_string();
    let inner = dir.join("inner_fx.json");
    std::fs::write(
        &inner,
        format!(
            r#"{{"duration":6,"background":[40,50,70,255],"layers":[
            {{"id":"t","type":"comp","path":"{teacher}","transform":{{"position":[540,960],"scale":0.8,"yaw":-25,"pitch":8}}}},
            {{"id":"mul","type":"shape","path":"rect","size":[600,200],"radius":30,"fill":[255,200,60,255],"blend":"multiply","transform":{{"position":[540,600],"rotation":-6}}}},
            {{"id":"glowtick","type":"shape","path":"polyline","points":[[0,50],[35,85],[100,0]],"stroke":[60,200,90,255],"stroke_width":14,"cap":"round","glow":{{"color":[255,220,120],"radius":10,"alpha":1.5}},"blend":"screen","transform":{{"position":[300,1300],"scale":[2.0,1.2]}}}},
            {{"id":"diff","type":"shape","path":"ellipse","size":[500,260],"fill":[255,255,255,255],"blend":"difference","transform":{{"position":[540,1600],"yaw":20}}}}
            ]}}"#
        ),
    )
    .unwrap();
    let inner = inner.display().to_string();
    let extra: Vec<cutout_core::Layer> = serde_json::from_str(&format!(
        r#"[
        {{"id":"edge3d","type":"comp","path":"{teacher}","edge":"clamp","transform":{{"position":[540,960],"scale":0.45,"yaw":22,"pitch":-6}}}},
        {{"id":"fx","type":"comp","path":"{inner}","transform":{{"position":[520,900],"scale":0.55,"rotation":4}}}},
        {{"id":"screen3d","type":"comp","path":"{inner}","blend":"screen","grade":{{"saturation":0.4}},"transform":{{"position":[760,1400],"scale":0.35,"yaw":35,"pitch":-12}}}},
        {{"id":"glowstretch","type":"comp","path":"{teacher}","glow":{{"color":[120,200,255],"radius":14,"alpha":1.2}},"transform":{{"position":[280,500],"scale":[0.3,0.2]}}}}
        ]"#
    ))
    .unwrap();
    scene.layers.extend(extra);
    let mut assets = Assets::new(scene::find_root(&path));
    let Some(mut gpu) = headless() else { return };
    // An opaque comp picture runs right to its rect's edge, so a pixel whose
    // centre sits on that edge can be in on one backend and out on the other
    // (rasterizer vs. the CPU's 0..1 test); the comps test above allows such
    // seam pixels too. Here a handful of single pixels, nothing more.
    compare_tol(&scene, &mut assets, &mut gpu, &[(0.5, 0.5), (2.0, 1.0), (3.4, 0.5)], "comps_fx_3d", 64, 0.00002);
    let _ = std::fs::remove_dir_all(&dir);
}
