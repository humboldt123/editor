//! Regression tests for bugs found porting real scenes.

use cutout_core::{plan, Assets, Backend, Scene};

fn scene(json: &str) -> Scene {
    serde_json::from_str(json).unwrap()
}

/// The reels repo (fonts for text tests), if it's here.
fn reels() -> Option<std::path::PathBuf> {
    let p = std::path::Path::new(&std::env::var("HOME").unwrap_or_default()).join("Documents/Editing/Reels");
    if p.join("assets/fonts").is_dir() {
        Some(p)
    } else {
        eprintln!("no reels repo (fonts): skipping");
        None
    }
}

fn render(s: &Scene, t: f32) -> image::RgbaImage {
    let mut assets = Assets::new(reels().unwrap_or_else(std::env::temp_dir));
    let mut errs = vec![];
    let p = plan::build(s, &mut assets, t, 1.0, &mut errs);
    assert!(errs.is_empty(), "{errs:?}");
    cutout_core::cpu::Cpu.render(&p).unwrap()
}

/// Bounding box [x0, y0, x1, y1] of the pixels where `f` holds.
fn bbox(img: &image::RgbaImage, f: impl Fn(&image::Rgba<u8>) -> bool) -> Option<[u32; 4]> {
    let mut b: Option<[u32; 4]> = None;
    for (x, y, p) in img.enumerate_pixels() {
        if f(p) {
            b = Some(match b {
                None => [x, y, x + 1, y + 1],
                Some(b) => [b[0].min(x), b[1].min(y), b[2].max(x + 1), b[3].max(y + 1)],
            });
        }
    }
    b
}
fn red(p: &image::Rgba<u8>) -> bool {
    p[0] > 200 && p[1] < 60 && p[2] < 60 && p[3] > 200
}

fn tmp_dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("cutout_engine_bugs_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn render_in(s: &Scene, root: &std::path::Path, t: f32) -> image::RgbaImage {
    let mut assets = Assets::new(root);
    let mut errs = vec![];
    let p = plan::build(s, &mut assets, t, 1.0, &mut errs);
    assert!(errs.is_empty(), "{errs:?}");
    cutout_core::cpu::Cpu.render(&p).unwrap()
}

fn component(raw: &str, inst: serde_json::Value) -> anyhow::Result<Scene> {
    let raw: serde_json::Value = serde_json::from_str(raw).unwrap();
    cutout_core::component::instantiate(&std::sync::Arc::new(raw), inst.as_object().unwrap(), 0.0)
}

/// 1. A bool param put where a number goes ("opacity": "p.show") loads, true or false.
#[test]
fn bool_param_loads() {
    let raw = r#"{"width":100,"height":100,"duration":1,"background":[0,0,0,255],"params":[{"key":"show","type":"bool","default":true}],
        "layers":[{"id":"a","type":"solid","color":[255,0,0,255],"size":[50,50],"transform":{"position":[50,50],"opacity":"p.show"}}]}"#;
    let on = component(raw, serde_json::json!({})).unwrap();
    assert!(bbox(&render(&on, 0.0), red).is_some());
    let on = component(raw, serde_json::json!({"show": true})).unwrap();
    assert!(bbox(&render(&on, 0.0), red).is_some());
    let off = component(raw, serde_json::json!({"show": false})).unwrap();
    assert!(bbox(&render(&off, 0.0), red).is_none());
    // and as a comp instance in a scene
    let d = tmp_dir("bool");
    std::fs::write(d.join("c.json"), raw).unwrap();
    let s = scene(&format!(r#"{{"width":100,"height":100,"duration":1,"background":[0,0,0,255],"layers":[{{"id":"c","type":"comp","path":"{}","params":{{"show":true}},"transform":{{"position":[50,50]}}}}]}}"#, d.join("c.json").display()));
    assert!(bbox(&render_in(&s, &d, 0.0), red).is_some());
}

/// 2. An inverted mask that cuts nothing (opacity 0) shows the whole layer;
/// an inverted matte whose layer shows nothing (opacity 0) too.
#[test]
fn inverted_mask_with_nothing_drawn_reveals_all() {
    let s = scene(r#"{"width":200,"height":200,"duration":1,"background":[0,0,0,255],"layers":[
        {"id":"a","type":"solid","color":[255,0,0,255],"size":[100,100],"transform":{"position":[100,100]},
         "mask":[{"shape":"rect","size":[50,50],"position":[25,25],"anchor":[0,0],"invert":true,"opacity":0}]}]}"#);
    assert_eq!(bbox(&render(&s, 0.0), red), Some([50, 50, 150, 150]));
    // half opacity: the hole is half cut, the rest untouched
    let s = scene(r#"{"width":200,"height":200,"duration":1,"background":[0,0,0,255],"layers":[
        {"id":"a","type":"solid","color":[255,0,0,255],"size":[100,100],"transform":{"position":[100,100]},
         "mask":[{"shape":"rect","size":[50,50],"position":[25,25],"anchor":[0,0],"invert":true,"opacity":0.5}]}]}"#);
    let img = render(&s, 0.0);
    assert!(img.get_pixel(55, 55)[0] > 250, "outside the hole stays");
    let mid = img.get_pixel(100, 100)[0];
    assert!((120..=135).contains(&mid), "the hole is half cut: {mid}");
    let s = scene(r#"{"width":200,"height":200,"duration":1,"background":[0,0,0,255],"layers":[
        {"id":"m","type":"solid","color":[255,255,255,255],"size":[50,50],"transform":{"position":[100,100],"opacity":0}},
        {"id":"a","type":"solid","color":[255,0,0,255],"size":[100,100],"transform":{"position":[100,100]},"matte":{"layer":"m","mode":"alpha_inverted"}}]}"#);
    assert_eq!(bbox(&render(&s, 0.0), red), Some([50, 50, 150, 150]));
}

/// 3. Children of a group sit in the group's own px (0..size from its
/// top-left), wherever its anchor is; v1 files keep measuring from the anchor.
#[test]
fn group_children_in_group_px() {
    for unit in [false, true] {
        let s = scene(&format!(r#"{{"width":400,"height":400,"duration":1,"background":[0,0,0,255],"layers":[
            {{"id":"g","type":"group","size":[200,100],"unit":{unit},"transform":{{"position":[200,200],"anchor":[0.5,0.5]}}}},
            {{"id":"k","type":"solid","color":[255,0,0,255],"size":[20,20],"parent":"g","transform":{{"position":[0,0],"anchor":[0,0]}}}}]}}"#));
        assert_eq!(bbox(&render(&s, 0.0), red), Some([100, 150, 120, 170]), "unit {unit}");
        // nested: an inner group at the outer one's center, its child at its own corner
        let s = scene(&format!(r#"{{"width":400,"height":400,"duration":1,"background":[0,0,0,255],"layers":[
            {{"id":"g","type":"group","size":[200,100],"unit":{unit},"transform":{{"position":[200,200],"anchor":[0.5,0.5],"scale":2}}}},
            {{"id":"h","type":"group","size":[100,50],"unit":{unit},"parent":"g","transform":{{"position":[100,50],"anchor":[0.5,0.5]}}}},
            {{"id":"k","type":"solid","color":[255,0,0,255],"size":[10,10],"parent":"h","transform":{{"position":[0,0],"anchor":[0,0]}}}}]}}"#));
        let b = bbox(&render(&s, 0.0), red).unwrap();
        assert!(b.iter().zip([100, 150, 120, 170]).all(|(x, y)| x.abs_diff(y) <= 1), "nested, unit {unit}: {b:?}");
        // a v1 file: measured from the anchor, as before
        let s = scene(&format!(r#"{{"version":1,"width":400,"height":400,"duration":1,"background":[0,0,0,255],"layers":[
            {{"id":"g","type":"group","size":[200,100],"unit":{unit},"transform":{{"position":[200,200],"anchor":[0.5,0.5]}}}},
            {{"id":"k","type":"solid","color":[255,0,0,255],"size":[20,20],"parent":"g","transform":{{"position":[0,0],"anchor":[0,0]}}}}]}}"#));
        assert_eq!(bbox(&render(&s, 0.0), red), Some([200, 200, 220, 220]), "v1, unit {unit}");
        // or by choice
        let s = scene(&format!(r#"{{"width":400,"height":400,"duration":1,"background":[0,0,0,255],"layers":[
            {{"id":"g","type":"group","size":[200,100],"unit":{unit},"origin":"anchor","transform":{{"position":[200,200],"anchor":[0.5,0.5]}}}},
            {{"id":"k","type":"solid","color":[255,0,0,255],"size":[20,20],"parent":"g","transform":{{"position":[0,0],"anchor":[0,0]}}}}]}}"#));
        assert_eq!(bbox(&render(&s, 0.0), red), Some([200, 200, 220, 220]), "origin anchor, unit {unit}");
    }
}

/// 4. Camera expressions inside a component read p.*.
#[test]
fn component_camera_sees_params() {
    let raw = r#"{"width":200,"height":200,"duration":1,"params":[{"key":"z","type":"number","default":2}],
        "camera":{"zoom":"p.z","focus":"[p.z*50, 100]"},
        "layers":[{"id":"a","type":"solid","color":[255,0,0,255],"size":[20,20],"transform":{"position":[100,100]}}]}"#;
    let s = component(raw, serde_json::json!({})).unwrap();
    let cam = plan::camera(&s, 0.0);
    assert_eq!(cam.det(), 4.0);
    let s = component(raw, serde_json::json!({"z": 1})).unwrap();
    assert_eq!(plan::camera(&s, 0.0).det(), 1.0);
    // and in the frame drawn: zoom 2 about [100, 100] doubles the square
    let s = component(raw, serde_json::json!({})).unwrap();
    let b = bbox(&render(&s, 0.0), red).unwrap();
    assert!(b.iter().zip([80, 80, 120, 120]).all(|(x, y)| x.abs_diff(y) <= 1), "{b:?}");
}

/// 5. The highlighter's jitter/blur size follows the scale the image is shown
/// at, however it got there: constant, an expression, scale_xy or a parent.
#[test]
fn marks_follow_evaluated_scale() {
    let d = tmp_dir("marks");
    image::RgbaImage::from_pixel(120, 60, image::Rgba([250, 250, 250, 255])).save(d.join("card.png")).unwrap();
    let card = d.join("card.png").display().to_string();
    let marks = r#""marks":[{"boxes":[[10,10,90,16],[10,32,60,16]],"seed":3}]"#;
    let base = |extra: &str, layer_tr: &str| {
        scene(&format!(r#"{{"width":300,"height":200,"duration":1,"background":[0,0,0,255],"layers":[{extra}
            {{"id":"img","type":"image","path":"{card}",{marks}{layer_tr}}}]}}"#))
    };
    let want = render_in(&base("", r#","transform":{"position":[150,100],"scale":2}"#), &d, 0.0);
    for (extra, tr) in [
        ("", r#","transform":{"position":[150,100],"scale":"2"}"#),
        ("", r#","transform":{"position":[150,100],"scale":"1 + 1"}"#),
        ("", r#","transform":{"position":[150,100],"scale":[2,2]}"#),
        (r#"{"id":"p","type":"solid","color":[0,0,0,0],"size":[1,1],"transform":{"position":[150,100],"scale":2,"anchor":[0,0]}},"#, r#","parent":"p","transform":{"position":[0,0]}"#),
    ] {
        let got = render_in(&base(extra, tr), &d, 0.0);
        let diff = want.as_raw().iter().zip(got.as_raw()).map(|(a, b)| (*a as i32 - *b as i32).abs()).max().unwrap();
        assert!(diff <= 2, "{tr}: max diff {diff}");
    }
}

/// 6. `list` params (arrays): shape points, mark boxes, gradient stops; any
/// type may have an array default; defaults are checked against the type.
#[test]
fn list_params() {
    let raw = r#"{"width":200,"height":200,"duration":1,"background":[0,0,0,255],
        "params":[{"key":"pts","type":"list","default":[[0,0],[100,0],[100,100],[0,100]]},
                  {"key":"stops","type":"list","default":[[0,[255,0,0,255]],[1,[255,0,0,255]]]},
                  {"key":"grow","type":"number","default":[{"t":0,"v":0},{"t":1,"v":10}]}],
        "layers":[{"id":"poly","type":"shape","path":"polygon","points":"p.pts","size":[100,100],
                   "fill":{"linear":{"from":[0,0],"to":[0,100],"stops":"p.stops"}},"transform":{"position":[100,100]}}]}"#;
    let s = component(raw, serde_json::json!({})).unwrap();
    assert_eq!(bbox(&render(&s, 0.0), red), Some([50, 50, 150, 150]));
    let s = component(raw, serde_json::json!({"pts": [[0, 0], [40, 0], [40, 40], [0, 40]]})).unwrap();
    assert_eq!(bbox(&render(&s, 0.0), red), Some([50, 50, 90, 90]));
    let decl: Vec<cutout_core::parts::Param> = serde_json::from_value(serde_json::from_str::<serde_json::Value>(raw).unwrap()["params"].clone()).unwrap();
    assert!(cutout_core::component::check_params(&decl).is_empty(), "{:?}", cutout_core::component::check_params(&decl));
    assert_eq!(cutout_core::component::resolve(&decl, &Default::default(), 0.5)["grow"], serde_json::json!(5.0));
    assert!(cutout_core::component::check_instance("c", &decl, serde_json::json!({"pts": [[1, 2]]}).as_object().unwrap()).is_empty());
    let bad = cutout_core::component::check_instance("c", &decl, serde_json::json!({"pts": 3}).as_object().unwrap());
    assert!(bad.len() == 1 && bad[0].contains("list"), "{bad:?}");
    // defaults that don't fit their type
    let decl: Vec<cutout_core::parts::Param> = serde_json::from_str(r#"[{"key":"n","type":"number","default":"lots"},{"key":"l","type":"list","default":5},{"key":"c","type":"color","default":[1,2]},{"key":"ok","type":"text","default":["a","b"]}]"#).unwrap();
    let errs = cutout_core::component::check_params(&decl);
    assert_eq!(errs.len(), 3, "{errs:?}");
    assert!(errs[0].contains("\"n\"") && errs[0].contains("number"), "{errs:?}");
    assert!(errs[1].contains("\"l\"") && errs[1].contains("list"), "{errs:?}");
}

/// 7. Text highlight ranges from params or expressions.
#[test]
fn text_mark_ranges_from_params() {
    if reels().is_none() {
        return;
    }
    let raw = r#"{"width":400,"height":100,"duration":1,"params":[{"key":"a","type":"number","default":2},{"key":"b","type":"number","default":5},{"key":"r","type":"list","default":[1,3]}],
        "layers":[{"id":"t1","type":"text","text":"HELLO WORLD","marks":[{"range":["p.a","p.b"]}],"transform":{"position":[200,50]}},
                  {"id":"t2","type":"text","text":"HELLO WORLD","marks":[{"range":"[p.a, p.a + 4]"}]},
                  {"id":"t3","type":"text","text":"HELLO WORLD","marks":[{"range":"p.r"}]},
                  {"id":"t4","type":"text","text":"HELLO WORLD","marks":[{"range":"{{p.r}}"}]}]}"#;
    let s = component(raw, serde_json::json!({})).unwrap();
    let ranges: Vec<(usize, usize)> = s.layers.iter().map(|l| match &l.kind {
        cutout_core::LayerKind::Text(t) => cutout_core::expr::with_params(cutout_core::component::numeric(&cutout_core::component::resolve(&s.params, &Default::default(), 0.0)), || t.marks[0].range_at(0.0)),
        _ => unreachable!(),
    }).collect();
    assert_eq!(ranges, vec![(2, 5), (2, 6), (1, 3), (1, 3)]);
    let s = component(raw, serde_json::json!({"a": 4})).unwrap();
    let cutout_core::LayerKind::Text(t) = &s.layers[1].kind else { panic!() };
    assert_eq!(cutout_core::expr::with_params(cutout_core::component::numeric(&cutout_core::component::resolve(&s.params, &Default::default(), 0.0)), || t.marks[0].range_at(0.0)), (4, 8));
    // a plain [a, b] still round-trips as integers
    let m: cutout_core::textfx::Mark = serde_json::from_str(r#"{"range":[5,11]}"#).unwrap();
    assert_eq!(serde_json::to_value(&m).unwrap()["range"], serde_json::json!([5, 11]));
    // and draws in a scene
    let plain = render(&component(raw, serde_json::json!({})).unwrap(), 0.0);
    assert!(plain.pixels().any(|p| p[0] > 240 && p[1] > 200 && p[2] < 120), "no highlighter drawn");
}

/// 8. Text size is a track: keys or an expression, re-rastered per whole px.
#[test]
fn animated_text_size() {
    let Some(root) = reels() else { return };
    let s = scene(r#"{"width":800,"height":400,"duration":2,"background":[0,0,0,255],"layers":[
        {"id":"t","type":"text","text":"GROW","color":[255,0,0,255],"size":[{"t":0,"v":40},{"t":1,"v":120}],"transform":{"position":[400,200]}}]}"#);
    let h = |t: f32| { let b = bbox(&render(&s, t), red).unwrap(); b[3] - b[1] };
    let (h0, h1) = (h(0.0), h(1.0));
    assert!((h1 as f32 / h0 as f32 - 3.0).abs() < 0.25, "{h0} -> {h1}");
    // the same as a fixed size 80 at the midpoint
    let fixed = scene(r#"{"width":800,"height":400,"duration":2,"background":[0,0,0,255],"layers":[
        {"id":"t","type":"text","text":"GROW","color":[255,0,0,255],"size":80,"transform":{"position":[400,200]}}]}"#);
    assert_eq!(render(&s, 0.5).as_raw(), render(&fixed, 0.0).as_raw());
    // whole px: 80.2 and 80.4 share a texture
    let a = Assets::new(root);
    let l = &s.layers[0];
    assert_eq!(a.key_for(l, 0.5025).unwrap(), a.key_for(l, 0.505).unwrap());
    assert_ne!(a.key_for(l, 0.5).unwrap(), a.key_for(l, 0.52).unwrap());
    // an expression
    let e = scene(r#"{"width":800,"height":400,"duration":2,"background":[0,0,0,255],"layers":[
        {"id":"t","type":"text","text":"GROW","color":[255,0,0,255],"size":"40 + 80*t","transform":{"position":[400,200]}}]}"#);
    assert_eq!(render(&e, 0.5).as_raw(), render(&fixed, 0.0).as_raw());
    // a plain size still saves as a number
    let back = serde_json::to_value(&fixed).unwrap();
    assert_eq!(back["layers"][0]["size"], serde_json::json!(80.0));
}

/// nprand past 4096 and npnormal against numpy (core/tests/data/numpy_rng.txt
/// from `default_rng(seed).random(130000)` / `.standard_normal(100000)`).
#[test]
fn numpy_uniforms_and_normals_match() {
    use cutout_core::expr::{np_normal_at, np_uniform_at};
    let data = include_str!("data/numpy_rng.txt");
    for line in data.lines() {
        let mut it = line.split_whitespace();
        let seed: u64 = it.next().unwrap().parse().unwrap();
        let mut zs = vec![];
        for kv in it {
            let (k, v) = kv.split_once('=').unwrap();
            let v: u64 = v.parse().unwrap();
            let want = f64::from_bits(v);
            match &k[..1] {
                "n" if k != "max" => assert_eq!(np_normal_at(seed, k[1..].parse().unwrap()), want, "seed {seed} {k}"),
                "u" => assert_eq!(np_uniform_at(seed, k[1..].parse().unwrap()), want, "seed {seed} {k}"),
                _ => {}
            }
            if k == "sum" || k == "max" || k == "argmax" {
                zs.push((k.to_string(), v));
            }
        }
        // every one of the 100k draws: same sum (to rounding) and the same extreme value
        let all: Vec<f64> = (0..100_000).map(|i| np_normal_at(seed, i)).collect();
        let sum: f64 = all.iter().sum();
        let want_sum = f64::from_bits(zs.iter().find(|z| z.0 == "sum").unwrap().1);
        assert!((sum - want_sum).abs() < 1e-9, "seed {seed}: sum {sum} vs {want_sum}");
        let (am, mx) = all.iter().enumerate().fold((0, 0.0f64), |a, (i, v)| if v.abs() > a.1 { (i, v.abs()) } else { a });
        assert_eq!(mx, f64::from_bits(zs.iter().find(|z| z.0 == "max").unwrap().1));
        assert_eq!(am as u64, zs.iter().find(|z| z.0 == "argmax").unwrap().1);
    }
    // expressions
    let e = |s: &str| cutout_core::expr::Expr::parse(s).unwrap().eval(&cutout_core::expr::vars_at(0.0));
    assert_eq!(e("nprand(42, 129599)"), np_uniform_at(42, 129599));
    assert_eq!(e("npnormal(7, 4096, 10, 2)"), 10.0 + 2.0 * np_normal_at(7, 4096));
}

/// 12. No "zero axis" warning for an expression scale_xy (its keys are just a base).
#[test]
fn scale_xy_expression_no_zero_axis_warning() {
    let s = scene(r#"{"width":100,"height":100,"duration":1,"layers":[
        {"id":"a","type":"solid","color":[255,0,0,255],"size":[10,10],"transform":{"position":[50,50],"scale":["1 + t", "1"]}},
        {"id":"b","type":"solid","color":[255,0,0,255],"size":[10,10],"transform":{"position":[50,50],"scale":[{"t":0,"v":[1,0]},{"t":1,"v":[1,1]}]}}]}"#);
    assert!(s.layers[0].transform.scale_xy.as_ref().map_or(false, |x| x.has_expr()));
    assert!(cutout_core::shape::check_layer(&s.layers[0]).is_empty(), "{:?}", cutout_core::shape::check_layer(&s.layers[0]));
    assert!(cutout_core::shape::check_layer(&s.layers[1]).iter().any(|w| w.contains("zero axis")));
}

/// 13. Colors take [r, g, b], [r, g, b, a] or "#hex" everywhere, so a color
/// param (4 channels) fits a 3-channel field like grade.tint_color.
#[test]
fn colors_take_three_or_four_channels() {
    let raw = r##"{"width":100,"height":100,"duration":1,"params":[{"key":"c","type":"color","default":[10,20,30,255]}],
        "layers":[{"id":"a","type":"solid","color":"p.c","size":[10,10],"grade":{"tint":0.5,"tint_color":"p.c"},
                   "sticker":{"color":"p.c"},"shadow":{"dx":4,"dy":4,"alpha":0.5,"color":"p.c"},"glow":{"color":"p.c","radius":4}},
                  {"id":"b","type":"solid","color":[1,2,3],"size":[10,10],"grade":{"tint_color":"#ff8000"}}]}"##;
    let s = component(raw, serde_json::json!({})).unwrap();
    let a = &s.layers[0];
    assert_eq!(a.grade.as_ref().unwrap().tint_color, [10, 20, 30]);
    assert_eq!(a.sticker.as_ref().unwrap().color, [10, 20, 30]);
    assert_eq!(a.shadow.as_ref().unwrap().color, [10, 20, 30]);
    assert_eq!(a.glow.as_ref().unwrap().color, [10, 20, 30]);
    let cutout_core::LayerKind::Solid(b) = &s.layers[1].kind else { panic!() };
    assert_eq!(b.color, [1, 2, 3, 255]);
    assert_eq!(s.layers[1].grade.as_ref().unwrap().tint_color, [255, 128, 0]);
}

/// 14. Sticker fields take params and expressions.
#[test]
fn sticker_fields_take_expressions() {
    let raw = r#"{"width":100,"height":100,"duration":1,"params":[{"key":"rough","type":"number","default":5},{"key":"w","type":"number","default":6}],
        "layers":[{"id":"a","type":"solid","color":[255,0,0,255],"size":[10,10],"sticker":{"rough":"p.rough","width":"p.w*2","seed":"1+2"}}]}"#;
    let s = component(raw, serde_json::json!({"rough": 2})).unwrap();
    let st = s.layers[0].sticker.as_ref().unwrap();
    assert_eq!((st.rough, st.width, st.seed), (2.0, 12.0, 3));
}

/// 15. A ternary choosing between vectors (colors, points) picks per component.
#[test]
fn vector_ternaries() {
    let c: cutout_core::Track<[u8; 4]> = serde_json::from_str(r#""t > 1 ? [255, 0, 0, 255] : [0, 0, 255, 255]""#).unwrap();
    assert_eq!(c.eval(0.0), [0, 0, 255, 255]);
    assert_eq!(c.eval(2.0), [255, 0, 0, 255]);
    let p: cutout_core::Track<cutout_core::Vec2> = serde_json::from_str(r#""t < 1 ? [10, 20] : (t < 2 ? [30, 40] : 5)""#).unwrap();
    assert_eq!(p.eval(0.0), [10.0, 20.0]);
    assert_eq!(p.eval(1.5), [30.0, 40.0]);
    assert_eq!(p.eval(3.0), [5.0, 5.0]);
    // in a component, on a shape fill
    let raw = r#"{"width":100,"height":100,"duration":1,"background":[0,0,0,255],"params":[{"key":"on","type":"bool","default":true}],
        "layers":[{"id":"bar","type":"shape","path":"rect","size":[40,40],"fill":"p.on ? [255, 0, 0, 255] : [0, 0, 0, 255]","transform":{"position":[50,50]}}]}"#;
    let s = component(raw, serde_json::json!({})).unwrap();
    assert!(bbox(&render(&s, 0.0), red).is_some(), "bar came out black");
}

/// 16. A unit group is drawn at the size it's shown: the sticker rim (and its
/// edge noise) keeps its proportion to the group when the group is scaled down.
#[test]
fn unit_group_rasterizes_at_shown_scale() {
    let mk = |scale: f32, size: f32, width: f32| {
        scene(&format!(r#"{{"width":400,"height":400,"duration":1,"background":[0,0,0,255],"layers":[
            {{"id":"g","type":"group","size":[{size},{size}],"unit":true,"sticker":{{"width":{width},"rough":0}},"transform":{{"position":[200,200],"scale":{scale}}}}},
            {{"id":"k","type":"solid","color":[255,0,0,255],"size":[{h},{h}],"parent":"g","transform":{{"position":[{c},{c}]}}}}]}}"#, h = size / 2.0, c = size / 2.0))
    };
    let white = |p: &image::Rgba<u8>| p[0] > 200 && p[1] > 200 && p[2] > 200;
    // a 200 px group at half scale vs the same thing drawn 100 px at 1:1
    let a = bbox(&render(&mk(0.5, 200.0, 16.0), 0.0), white).unwrap();
    let b = bbox(&render(&mk(1.0, 100.0, 8.0), 0.0), white).unwrap();
    assert!(a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 1), "{a:?} vs {b:?}");
    // and the scaled-down picture is built small
    let s = mk(0.5, 200.0, 16.0);
    let mut assets = Assets::new(std::env::temp_dir());
    let mut errs = vec![];
    let p = plan::build(&s, &mut assets, 0.0, 1.0, &mut errs);
    let it = p.items.iter().find(|i| s.layers[i.layer].id == "g").unwrap();
    assert!(it.tex.w < 160, "group texture {} px wide", it.tex.w);
}

/// numpy grain as a fill: cell (c, r) is rng.random((rows, cols))[r, c] / rng.normal.
#[test]
fn numpy_fills() {
    let s = scene(r#"{"width":60,"height":40,"duration":1,"background":[0,0,0,255],"layers":[
        {"id":"u","type":"shape","path":"rect","size":[60,40],"fill":{"nprand":{"seed":42,"grid":[30,20],"scale":2}},"transform":{"position":[30,20]}}]}"#);
    let img = render(&s, 0.0);
    let u = cutout_core::expr::np_uniforms(42, 600);
    for (c, r) in [(0usize, 0usize), (7, 3), (29, 19), (12, 11)] {
        let want = (u[r * 30 + c] * 255.0) as i32;
        let got = img.get_pixel(c as u32 * 2 + 1, r as u32 * 2 + 1)[0] as i32;
        assert!((got - want).abs() <= 1, "cell {c},{r}: {got} vs {want}");
    }
    let s = scene(r#"{"width":60,"height":40,"duration":1,"background":[0,0,0,255],"layers":[
        {"id":"n","type":"shape","path":"rect","size":[60,40],"fill":{"npnormal":{"seed":7,"grid":[60,40],"mean":0.5,"sigma":0.1}},"transform":{"position":[30,20]}}]}"#);
    let img = render(&s, 0.0);
    for i in [0u64, 1, 333, 2399] {
        let want = ((0.5 + 0.1 * cutout_core::expr::np_normal_at(7, i)).clamp(0.0, 1.0) * 255.0) as i32;
        let got = img.get_pixel((i % 60) as u32, (i / 60) as u32)[0] as i32;
        assert!((got - want).abs() <= 1, "{i}: {got} vs {want}");
    }
}
