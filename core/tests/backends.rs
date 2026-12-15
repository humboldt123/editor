//! CPU and GPU backends must draw the same pixels (within a small tolerance).
//! Needs a GPU: `cargo test -p cutout-core --features gpu --release`.
//! Skips (passes with a note) when no adapter is available, e.g. in the cloud sandbox.
#![cfg(feature = "gpu")]

use cutout_core::{gpu::Gpu, plan, scene, Assets, Backend, Scene};
use std::path::Path;

fn test_scene() -> Option<(std::path::PathBuf, Scene)> {
    // the test scene and its images live in the reels repo
    let path = std::env::var("CUTOUT_TEST_SCENE").map(std::path::PathBuf::from).unwrap_or_else(|_| {
        Path::new(&std::env::var("HOME").unwrap_or_default()).join("Documents/Editing/Reels/scripts/cutout/scenes/subliminal/inserts/parts_subliminal_teacher.json")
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
    // at half res a few homography edge texels (3 of ~2M channels) land up to 9 levels apart
    compare_tol(&s3, &mut assets, &mut gpu, &[(0.3, 1.0), (3.3, 0.5), (5.9, 1.0)], "3d", 16, 0.00002);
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
        Path::new(&std::env::var("HOME").unwrap_or_default()).join("Documents/Editing/Reels/scripts/cutout/scenes/subliminal/inserts/parts_subliminal_teacher.json")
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

/// A blank scene in the reels project (fonts and character art), 540x960.
fn blank(layers: &str, post: &str) -> Option<(std::path::PathBuf, Scene)> {
    let (path, _) = test_scene()?;
    let json = format!(r#"{{"width":540,"height":960,"fps":30,"duration":4,"background":[38,40,52,255],"post":{post},"layers":{layers}}}"#);
    let mut scene: Scene = serde_json::from_str(&json).unwrap();
    scene.layers.iter_mut().for_each(|l| l.t_out = None);
    Some((path, scene))
}

/// Every effect in the registry, each on its own tile (defaults plus a keyed
/// mix), then the same tiles under scene post effects.
#[test]
fn cpu_and_gpu_agree_on_every_effect() {
    let tiles: Vec<String> = cutout_core::fx::EFFECTS
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let (x, y) = (70.0 + (i % 4) as f32 * 133.0, 70.0 + (i / 4) as f32 * 120.0);
            let extra = match d.name {
                "shader" => r#","code":"fn shade(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32> { let c = input(uv + vec2(0.03 * sin(uv.y * 20.0 + u.time), 0.0)); return vec4(c.bgr, c.a); }""#,
                "expr" => r#","r":"r*(0.5+0.5*sin(x/8))""#,
                "color_key" => r#","color":[230,120,60,255],"tolerance":0.2,"dilate":3,"blur":1.5"#,
                _ => "",
            };
            format!(
                r#"{{"id":"fx{i}","type":"shape","path":"rect","radius":18,"size":[100,100],"fill":{{"radial":{{"center":[35,30],"radius":80,"stops":[[0,[255,240,200,255]],[0.5,[230,120,60,255]],[1,[60,30,140,255]]]}}}},"stroke":[20,20,30,255],"stroke_width":5,"sticker":{{"width":4}},"transform":{{"position":[{x},{y}],"rotation":{r}}},"effects":[{{"type":"{n}","mix":[{{"t":0,"v":0.4}},{{"t":3,"v":1,"ease":{{"back":2.5}}}}]{extra}}}]}}"#,
                r = (i as f32 * 7.0) % 20.0 - 10.0,
                n = d.name
            )
        })
        .collect();
    let layers = format!("[{}]", tiles.join(","));
    let Some((path, mut scene)) = blank(&layers, "[]") else { return };
    let mut assets = Assets::new(scene::find_root(&path));
    let Some(mut gpu) = headless() else { return };
    compare(&scene, &mut assets, &mut gpu, &[(0.5, 1.0), (2.2, 0.5)], "every_effect");
    scene.post = serde_json::from_str(r#"[{"type":"radial_blur","amount":[{"t":0,"v":0.08},{"t":1,"v":0}]},{"type":"chromatic","amount":4},{"type":"vignette","amount":0.6,"wx":1,"wy":0.6,"power":2},{"type":"dither","px":2,"levels":4}]"#).unwrap();
    compare(&scene, &mut assets, &mut gpu, &[(0.3, 1.0), (1.5, 0.5)], "post_effects");
}

/// Masks, track mattes, adjustment layers (with a text matte), unit groups
/// with parents, repeaters with expressions, eases, procedural fills,
/// pixel-art sampling, the new blends, dashes, boolean ops and follow-path.
#[test]
fn cpu_and_gpu_agree_on_layers_and_compositing() {
    let clawd = "assets/characters/clawd/dancing_00.png";
    let layers = format!(
        r#"[
        {{"id":"noise","type":"shape","path":"rect","size":[540,300],"fill":{{"noise":{{"scale":40,"octaves":3,"speed":0.5,"stops":[[0,[30,40,80,255]],[1,[200,120,240,255]]]}}}},"transform":{{"position":[270,150]}}}},
        {{"id":"checker","type":"shape","path":"rect","size":[260,160],"fill":{{"checker":{{"size":20,"a":[240,230,210,255],"b":[40,40,40,255]}}}},"transform":{{"position":[140,420]}},
          "mask":[{{"shape":"ellipse","size":[220,140],"feather":[{{"t":0,"v":0}},{{"t":2,"v":20}}]}},{{"shape":"rect","size":[60,200],"mode":"subtract","position":[130,80]}}]}},
        {{"id":"stripes","type":"shape","path":"ellipse","size":[220,220],"fill":{{"stripes":{{"width":14,"angle":30,"a":[255,210,80,255],"b":[200,50,60,255]}}}},"transform":{{"position":[400,420]}},"matte":{{"layer":"mattetext","mode":"luma"}}}},
        {{"id":"mattetext","type":"text","text":"MATTE","size":80,"color":[255,255,255,255],"transform":{{"position":[400,420],"anchor":[0.5,0.5]}}}},
        {{"id":"pix","type":"image","path":"{clawd}","sampling":"nearest","transform":{{"position":[90.3,620.3],"scale":0.1037}}}},
        {{"id":"flip","type":"image","path":"{clawd}","frames":"assets/characters/clawd/dancing_*.png","frame":"t*8","transform":{{"position":[230,620],"scale":0.09}}}},
        {{"id":"tiles","type":"image","path":"{clawd}","tile":{{"size":[200,120],"repeat":"both","scale":0.15,"offset":"[t*20, 0]"}},"radius":16,"transform":{{"position":[420,620]}}}},
        {{"id":"grp","type":"group","size":[300,200],"unit":true,"sticker":{{"width":6}},"shadow":{{"dx":6,"dy":8,"alpha":0.5}},"transform":{{"position":[270,800],"rotation":"sin(t*2)*8","anchor":[0.5,0.5]}}}},
        {{"id":"kid1","type":"shape","path":"ellipse","size":[90,90],"fill":[90,200,120,255],"parent":"grp","transform":{{"position":[-60,0],"anchor":[0.5,0.5]}}}},
        {{"id":"kid2","type":"shape","path":"rect","size":[90,90],"fill":[230,200,60,255],"blend":"overlay","parent":"grp","transform":{{"position":[30,10],"anchor":[0.5,0.5],"rotation":"t*90"}}}},
        {{"id":"bricks","type":"shape","path":"rect","size":[40,20],"fill":"[200, 90+copy*20, 70, 255]","stroke":[30,20,20,255],"stroke_width":2,"repeat":{{"count":6}},
          "transform":{{"position":"[60 + (copy%3)*42 + rand(copy)*4*t*60, 880 + floor(copy/3)*22 + 0.5*900*max(t-0.5-rand(copy+9)*0.3,0)^2]","rotation":"max(t-0.5,0)*(rand(copy+3)-0.5)*400","anchor":[0.5,0.5]}}}},
        {{"id":"wave","type":"shape","path":"polyline","points":["[u*240, 40+20*sin(u*12-t*4)]","[u*240, 40+20*sin(u*12-t*4)]","[u*240, 40+20*sin(u*12-t*4)]","[u*240, 40+20*sin(u*12-t*4)]","[u*240, 40+20*sin(u*12-t*4)]","[u*240, 40+20*sin(u*12-t*4)]","[u*240, 40+20*sin(u*12-t*4)]","[u*240, 40+20*sin(u*12-t*4)]"],"size":[240,80],"stroke":[120,220,255,255],"stroke_width":"3+2*sin(t*3)","cap":"round","join":"round","transform":{{"position":[290,880]}}}},
        {{"id":"path","type":"shape","path":"ellipse","size":[200,120],"fill":null,"stroke":[255,255,255,180],"stroke_width":3,"dash":[10,6],"dash_offset":"t*30","transform":{{"position":[120,300]}}}},
        {{"id":"dots","type":"shape","path":"ellipse","size":[12,12],"fill":[255,230,120,255],"repeat":{{"count":5}},"transform":{{"position":[0,0],"anchor":[0.5,0.5]}},"follow":{{"path":"path","progress":"t/3+copy/5","loop":true}}}},
        {{"id":"arrow","type":"shape","path":"polygon","points":[[0,0],[24,8],[0,16]],"fill":[255,120,90,255],"transform":{{"position":[0,0],"anchor":[0.5,0.5]}},"follow":{{"path":[[300,250],[420,320],[520,260]],"progress":[{{"t":0,"v":0}},{{"t":3,"v":1,"ease":{{"steps":6}}}}],"orient":true}}}},
        {{"id":"donut","type":"shape","path":"ellipse","size":[110,110],"fill":[220,70,90,255],"blend":"lighten","ops":[{{"op":"subtract","path":"ellipse","size":[50,50],"offset":[30,30]}},{{"op":"xor","path":"rect","size":[130,24],"offset":[-10,43]}}],"transform":{{"position":[470,760],"anchor":[0.5,0.5]}}}},
        {{"id":"dark","type":"solid","size":[120,60],"color":[90,90,200,255],"blend":"darken","transform":{{"position":[470,760]}}}},
        {{"id":"label","type":"text","text":"{{100*clamp(t/3,0,1):.1}}%","size":44,"color":[255,255,255,255],"stroke":{{"width":4,"color":[20,20,20,255]}},"reveal":[{{"t":0,"v":0}},{{"t":1,"v":6}}],"reveal_mode":"pop","transform":{{"position":[270,930],"anchor":[0.5,0.5],"scale":[{{"t":0,"v":0.6}},{{"t":2,"v":2.2,"ease":"elastic"}}]}},"shake":[{{"t":0.3,"amp":6,"dur":3,"mode":"random","seed":3,"decay":false}}]}},
        {{"id":"adj","type":"adjustment","effects":[{{"type":"invert"}},{{"type":"hue_shift","hue":40}}],"matte":{{"layer":"adjtext","mode":"alpha"}},"in":0.2}},
        {{"id":"adjtext","type":"text","text":"ADJUST","size":96,"color":[255,255,255,255],"transform":{{"position":[270,170],"anchor":[0.5,0.5]}}}},
        {{"id":"bw","type":"adjustment","effects":[{{"type":"posterize","levels":5}}],"mask":[{{"shape":"rect","size":[200,960],"position":[440,0],"feather":10}}]}}
        ]"#
    );
    let Some((path, scene)) = blank(&layers, "[]") else { return };
    let mut assets = Assets::new(scene::find_root(&path));
    let mut errs = vec![];
    let p = plan::build(&scene, &mut assets, 1.0, 1.0, &mut errs);
    assert!(errs.is_empty(), "{errs:?}");
    // the group draws its children once; the matte text layers stay hidden
    assert!(!p.items.iter().any(|i| ["kid1", "kid2", "mattetext", "adjtext"].contains(&scene.layers[i.layer].id.as_str())));
    let Some(mut gpu) = headless() else { return };
    compare(&scene, &mut assets, &mut gpu, &[(0.0, 1.0), (1.1, 1.0), (2.6, 0.5)], "layers_compositing");
}

/// A shader layer and a component instance with keyed params.
#[test]
fn cpu_and_gpu_agree_on_shaders_and_components() {
    if cutout_core::shader::available().is_err() {
        eprintln!("no adapter for shaders: skipping");
        return;
    }
    let dir = std::env::temp_dir().join(format!("cutout_comp_param_test_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let comp = dir.join("ring.json");
    std::fs::write(
        &comp,
        r#"{"width":200,"height":200,"duration":2,"params":[{"key":"value","type":"number","default":50},{"key":"color","type":"color","default":[80,200,120,255]}],
        "layers":[{"id":"bg","type":"shape","path":"ellipse","size":[160,160],"fill":null,"stroke":[255,255,255,60],"stroke_width":14,"transform":{"position":[100,100],"anchor":[0.5,0.5]}},
                  {"id":"arc","type":"shape","path":"ellipse","size":[160,160],"fill":null,"stroke":"p.color","stroke_width":14,"cap":"round","trim":"p.value/100","transform":{"position":[100,100],"anchor":[0.5,0.5],"rotation":-90}}]}"#,
    )
    .unwrap();
    let c = comp.display().to_string();
    let layers = format!(
        r#"[
        {{"id":"sky","type":"shader","size":[540,400],"params":[2.0,"t"],"colors":[[255,180,80,255],[40,60,160,255]],"code":"fn shade(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32> {{ let n = noise(uv * 6.0 + vec2(param(1), 0.0)); return vec4(mix(u.colors[1].rgb, u.colors[0].rgb, uv.y * n * param(0)), 1.0); }}","transform":{{"position":[270,200]}}}},
        {{"id":"r1","type":"comp","path":"{c}","params":{{"value":[{{"t":0,"v":0}},{{"t":3,"v":100}}]}},"transform":{{"position":[150,600]}}}},
        {{"id":"r2","type":"comp","path":"{c}","params":{{"value":"50+40*sin(t*2)","color":[214,52,40,255]}},"sticker":{{"width":5}},"transform":{{"position":[390,600]}}}}
        ]"#
    );
    let Some((path, scene)) = blank(&layers, "[]") else { return };
    let mut assets = Assets::new(scene::find_root(&path));
    let Some(mut gpu) = headless() else { return };
    compare(&scene, &mut assets, &mut gpu, &[(0.4, 1.0), (2.5, 1.0)], "shaders_components");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The engine-bug fixes: groups in their own px (scaled unit groups with a
/// sticker drawn at their shown size), growing text, inverted masks at
/// opacity 0, numpy grain fills and vector ternary fills.
#[test]
fn cpu_and_gpu_agree_on_engine_fixes() {
    let layers = r#"[
        {"id":"grain","type":"shape","path":"rect","size":[540,960],"fill":{"npnormal":{"seed":3,"grid":[135,240],"scale":4,"sigma":0.08,"fps":30,"stops":[[0,[0,0,0,90]],[1,[255,255,255,90]]]}},"transform":{"position":[270,480]}},
        {"id":"g","type":"group","size":[300,200],"unit":true,"sticker":{"width":10},"transform":{"position":[270,300],"anchor":[0.5,0.5],"scale":"0.45 + 0.3*t"}},
        {"id":"k1","type":"shape","path":"ellipse","size":[120,120],"fill":"t > 1 ? [90, 200, 120, 255] : [230, 90, 60, 255]","parent":"g","transform":{"position":[80,100]}},
        {"id":"k2","type":"solid","color":[230,200,60,255],"size":[100,80],"parent":"g","transform":{"position":[220,100]}},
        {"id":"title","type":"text","text":"GROW","color":[255,255,255,255],"size":[{"t":0,"v":40},{"t":2,"v":110}],"transform":{"position":[270,620]}},
        {"id":"holed","type":"solid","color":[120,160,255,255],"size":[200,120],"transform":{"position":[270,820]},
         "mask":[{"shape":"ellipse","size":[80,80],"position":[100,60],"invert":true,"opacity":[{"t":0,"v":0},{"t":2,"v":1}]}]}
        ]"#;
    let Some((path, scene)) = blank(layers, "[]") else { return };
    let mut assets = Assets::new(scene::find_root(&path));
    let Some(mut gpu) = headless() else { return };
    compare(&scene, &mut assets, &mut gpu, &[(0.0, 1.0), (1.3, 1.0), (2.0, 0.5)], "engine_fixes");
}
