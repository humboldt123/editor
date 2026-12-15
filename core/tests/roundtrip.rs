//! Every scene under CUTOUT_ROUNDTRIP_DIR (default: the reels folder) loads and
//! saves back to the same JSON: new fields stay out of old files, and keys
//! this build doesn't know (notes, tool metadata) are kept.

use cutout_core::scene::Scene;
use serde_json::Value;

fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with('.') || name == "node_modules" || name == "venv" || name == ".venv" {
            continue;
        }
        if p.is_dir() {
            walk(&p, out);
        } else if p.extension().map_or(false, |e| e == "json") {
            out.push(p);
        }
    }
}

/// Fields added with effects/expressions: never written into a file that didn't have them.
/// (`radius` is new on image/frames/comp layers; captions always wrote theirs.)
const NEW_KEYS: &[&str] = &["effects", "mask", "matte", "repeat", "sampling", "parent", "grade_before_sticker", "post", "expr", "params"];

fn approx(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-6 * a.abs().max(1.0) + 1e-6
}

/// Notes survive, numbers keep their values (to f32 precision), and `now`
/// adds none of NEW_KEYS.
fn covers(was: &Value, now: &Value, at: &str, why: &mut Vec<String>) {
    match (was, now) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, va) in a {
                // defaults may be dropped or written out; unknown keys must survive
                if let Some(vb) = b.get(k) {
                    covers(va, vb, &format!("{at}.{k}"), why);
                } else if k == "notes" || k.starts_with("zz_") {
                    why.push(format!("{at}.{k} dropped"));
                }
            }
            // layer objects (".layers[3]") and the scene ("")
            let layer = at.starts_with(".layers[") && at.ends_with(']') && !at[1..].contains('.');
            for k in b.keys() {
                let new = if at.is_empty() { k == "post" || k == "params" } else { layer && NEW_KEYS.contains(&k.as_str()) };
                if !a.contains_key(k) && new {
                    why.push(format!("{at}.{k} added"));
                }
            }
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => a.iter().zip(b).enumerate().for_each(|(i, (x, y))| covers(x, y, &format!("{at}[{i}]"), why)),
        (Value::Number(a), Value::Number(b)) if !approx(a.as_f64().unwrap(), b.as_f64().unwrap()) => why.push(format!("{at}: was {a} now {b}")),
        // other shape changes are the serializer's normal form (e.g. [s, s] scale -> scale_xy)
        _ => {}
    }
}

#[test]
fn scenes_round_trip() {
    let dir = std::env::var("CUTOUT_ROUNDTRIP_DIR").unwrap_or_else(|_| format!("{}/Documents/Editing/Reels", std::env::var("HOME").unwrap_or_default()));
    let mut files = vec![];
    walk(std::path::Path::new(&dir), &mut files);
    let (mut n, mut bad) = (0, vec![]);
    for f in files {
        let Ok(txt) = std::fs::read_to_string(&f) else { continue };
        let Ok(v) = serde_json::from_str::<Value>(&txt) else { continue };
        // scenes only: not words files, library.json or parts (no canvas)
        let name = f.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if !v.get("layers").map_or(false, |l| l.is_array()) || v.get("width").is_none() || name.ends_with("_words.json") || name == "library.json" || f.components().any(|c| c.as_os_str() == "parts") {
            continue;
        }
        // a component template ("p.color" where a color goes) loads with its param defaults
        if cutout_core::component::is_component(&v) {
            match cutout_core::component::instantiate(&std::sync::Arc::new(v.clone()), &Default::default(), 0.0) {
                Ok(_) => n += 1,
                Err(e) => bad.push(format!("{}: component with defaults: {e:#}", f.display())),
            }
            continue;
        }
        let s: Scene = match serde_json::from_value(v.clone()) {
            Ok(s) => s,
            Err(e) => {
                bad.push(format!("{}: load: {e}", f.display()));
                continue;
            }
        };
        n += 1;
        let back = serde_json::to_value(&s).unwrap();
        let mut why = vec![];
        covers(&v, &back, "", &mut why);
        // saving twice changes nothing
        let again = serde_json::to_value(serde_json::from_value::<Scene>(back.clone()).unwrap()).unwrap();
        if again != back {
            why.push("second save differs".into());
        }
        if !why.is_empty() {
            bad.push(format!("{}:\n  {}", f.display(), why.into_iter().take(4).collect::<Vec<_>>().join("\n  ")));
        }
    }
    eprintln!("{n} scenes round-tripped, {} differ", bad.len());
    for b in bad.iter().take(12) {
        eprintln!("{b}");
    }
    assert!(bad.is_empty());
    // unknown fields and notes survive on scenes and layers
    let src = r#"{"width":100,"height":100,"fps":30,"duration":1,"notes":"scene notes","made_by":{"tool":"x"},
        "layers":[{"id":"a","type":"solid","size":[10,10],"color":[1,2,3,255],"notes":"why this is here","zz_custom":[1,2]}]}"#;
    let s: Scene = serde_json::from_str(src).unwrap();
    let back = serde_json::to_value(&s).unwrap();
    assert_eq!(back["notes"], "scene notes");
    assert_eq!(back["made_by"]["tool"], "x");
    assert_eq!(back["layers"][0]["notes"], "why this is here");
    assert_eq!(back["layers"][0]["zz_custom"], serde_json::json!([1, 2]));
    // a kind's own fields are never duplicated into the unknown map
    let txt = serde_json::to_string(&s).unwrap();
    assert_eq!(txt.matches("\"size\"").count(), 1);
    assert_eq!(txt.matches("\"type\"").count(), 1);
}

