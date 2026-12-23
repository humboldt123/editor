//! Components: scenes with `params`, used as comp layers whose instances set
//! those params (keyframeable), so one file makes many different little
//! animated things.
//!
//! ```json
//! {"width": 400, "height": 400, "fps": 30, "duration": 2,
//!  "params": [{"key": "color", "type": "color", "default": [214, 52, 40, 255]},
//!             {"key": "speed", "type": "number", "default": 1, "min": 0, "max": 4},
//!             {"key": "label", "type": "text", "default": "GO"}],
//!  "layers": [{"id": "dot", "type": "shape", "path": "ellipse", "size": [200, 200], "fill": "p.color",
//!              "transform": {"position": [200, 200], "rotation": "p.speed*t*360"}},
//!             {"id": "label", "type": "text", "text": "{{p.label}}!", ...}]}
//! ```
//!
//! In the template, a string that is exactly `"p.key"` or `"{{p.key}}"`
//! becomes the value itself (a number, a color array, a path); `{{p.key}}`
//! inside a longer string is spliced in as text; and expressions anywhere
//! read numbers as `p.key`. An instance:
//! `{"type": "comp", "path": "components/dot.json", "params": {"color": [40, 90, 200, 255], "speed": [{"t": 0, "v": 0}, {"t": 2, "v": 3}]}}`.
//! Number and color params take keys or expressions like any track; they're
//! evaluated at the parent's time.

use crate::library::MediaKind;
use crate::anim::Track;
use crate::parts::{Param, ParamKind};
use crate::scene::Scene;
use anyhow::{anyhow, Result};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::Arc;

/// Does this scene JSON declare params?
pub fn is_component(raw: &Value) -> bool {
    raw.get("params").and_then(|p| p.as_array()).map_or(false, |a| !a.is_empty())
}

/// The params' values at t: the instance's where set (evaluated), else the defaults.
pub fn resolve(decl: &[Param], inst: &Map<String, Value>, t: f32) -> Map<String, Value> {
    let mut out = Map::new();
    for p in decl {
        let v = inst.get(&p.key).unwrap_or(&p.default);
        out.insert(p.key.clone(), eval_value(p, v, t));
    }
    // undeclared keys pass through as given
    for (k, v) in inst {
        if !out.contains_key(k) {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

fn eval_value(p: &Param, v: &Value, t: f32) -> Value {
    match p.kind {
        ParamKind::Number => match serde_json::from_value::<Track<f32>>(v.clone()) {
            Ok(tr) => serde_json::json!(tr.eval(t)),
            Err(_) => v.clone(),
        },
        ParamKind::Color => {
            if let Some(c) = v.as_str().and_then(crate::parts::parse_color) {
                return serde_json::json!(c);
            }
            match serde_json::from_value::<Track<[u8; 4]>>(v.clone()) {
                Ok(tr) => serde_json::json!(tr.eval(t)),
                Err(_) => match serde_json::from_value::<[u8; 3]>(v.clone()) {
                    Ok(c) => serde_json::json!([c[0], c[1], c[2], 255]),
                    Err(_) => v.clone(),
                },
            }
        }
        ParamKind::Bool => match v {
            Value::Bool(_) => v.clone(),
            Value::Number(n) => Value::Bool(n.as_f64().unwrap_or(0.0) != 0.0),
            Value::String(s) => Value::Bool(matches!(s.as_str(), "true" | "yes" | "on" | "1")),
            _ => Value::Bool(false),
        },
        // a list of lines
        ParamKind::Text => match v {
            Value::Array(a) => Value::String(a.iter().map(text_of).collect::<Vec<_>>().join("\n")),
            _ => v.clone(),
        },
        _ => v.clone(),
    }
}

/// What a value of each type looks like (for messages).
fn kind_help(k: ParamKind) -> &'static str {
    match k {
        ParamKind::Number => "number: a number, keys [{\"t\", \"v\"}, ...] or an expression",
        ParamKind::Color => "color: [r, g, b], [r, g, b, a], \"#rrggbb\", keys or per-channel expressions",
        ParamKind::Bool => "bool: true/false or 0/1",
        ParamKind::Choice => "choice: one of its choices",
        ParamKind::List => "list: a JSON array, e.g. [[x, y, w, h], ...]",
        ParamKind::Text => "text: a string (or a list of lines)",
        ParamKind::Image => "image: a path",
    }
}

/// Does a value (an instance's or a default) fit the param's type? Err says why not.
pub fn fits(p: &Param, v: &Value) -> Result<(), String> {
    let num_or_str = |x: &Value| x.is_number() || x.is_string();
    let ok = match p.kind {
        ParamKind::Number => match v {
            // a list of plain numbers is a list param, not keys
            Value::Array(a) if !a.iter().all(|k| k.is_object()) => false,
            _ => serde_json::from_value::<Track<f32>>(v.clone()).map_or(false, |tr| tr.expr.as_ref().map_or(true, |x| x.errors().is_empty())),
        },
        ParamKind::Color => match v {
            Value::String(s) => crate::parts::parse_color(s).is_some() || crate::expr::Expr::parse(s).is_ok(),
            Value::Array(a) if a.iter().all(|k| k.is_object()) => serde_json::from_value::<Track<[u8; 4]>>(v.clone()).is_ok(),
            Value::Array(a) => (a.len() == 3 || a.len() == 4) && a.iter().all(num_or_str),
            _ => false,
        },
        ParamKind::Bool => v.is_boolean() || v.is_number() || matches!(v.as_str(), Some("true" | "false" | "yes" | "no" | "on" | "off" | "1" | "0")),
        ParamKind::Choice => v.as_str().map_or(false, |s| p.choices.is_empty() || p.choices.iter().any(|c| c.value() == s)),
        ParamKind::List => v.is_array(),
        ParamKind::Text => v.is_string() || v.is_number() || v.as_array().map_or(false, |a| a.iter().all(num_or_str)),
        ParamKind::Image => v.is_string(),
    };
    if ok {
        Ok(())
    } else {
        Err(format!("doesn't fit its type ({})", kind_help(p.kind)))
    }
}

/// Problems with a component's own param declarations: duplicate keys, defaults that don't fit their type.
pub fn check_params(decl: &[Param]) -> Vec<String> {
    let mut out = vec![];
    for (i, p) in decl.iter().enumerate() {
        if decl[..i].iter().any(|q| q.key == p.key) {
            out.push(format!("param \"{}\" is declared twice", p.key));
        }
        if p.default.is_null() {
            continue;
        }
        if let Err(e) = fits(p, &p.default) {
            out.push(format!("param \"{}\": default {} {e}", p.key, p.default));
        }
    }
    out
}

/// Numbers the expressions see as `p.key` (bools as 0/1; text that parses as a number too).
pub fn numeric(values: &Map<String, Value>) -> Arc<HashMap<String, f64>> {
    Arc::new(
        values
            .iter()
            .filter_map(|(k, v)| {
                let n = match v {
                    Value::Number(n) => n.as_f64(),
                    Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
                    Value::String(s) => s.trim().parse().ok(),
                    _ => None,
                }?;
                Some((k.clone(), n))
            })
            .collect(),
    )
}

/// Run `f` with a component scene's params readable as `p.key` (its defaults,
/// which an instance's values have replaced). Plain scenes: just `f`.
pub fn with_scene_params<R>(scene: &Scene, t: f32, f: impl FnOnce() -> R) -> R {
    if scene.params.is_empty() {
        return f();
    }
    crate::expr::with_params(numeric(&resolve(&scene.params, &Default::default(), t)), f)
}

/// Is this one of the numbers `measured` fills in (not a setting to show)?
pub fn is_measured(decl: &[Param], key: &str) -> bool {
    matches!(key, "canvas_w" | "canvas_h")
        || key.strip_suffix("_w").or(key.strip_suffix("_h")).is_some_and(|k| decl.iter().any(|p| p.key == k && p.kind == ParamKind::Image))
}

/// The instance's params, plus the sizes the component asks for by declaring
/// number params of these names: `<key>_w` and `<key>_h`, the size in px of the
/// picture or video at the image param `<key>`; `canvas_w` and `canvas_h`, the
/// canvas of the scene it's in. What the instance sets itself stays.
pub fn measured(decl: &[Param], inst: &Map<String, Value>, root: &std::path::Path, canvas: Option<[u32; 2]>) -> Map<String, Value> {
    let mut out = inst.clone();
    for p in decl.iter().filter(|p| !inst.contains_key(&p.key) && is_measured(decl, &p.key)) {
        let (of, side) = p.key.split_at(p.key.len() - 2);
        let size = if of == "canvas" {
            canvas.map(|c| (c[0], c[1]))
        } else {
            let path = inst.get(of).or_else(|| decl.iter().find(|q| q.key == of).map(|q| &q.default)).and_then(|v| v.as_str()).filter(|s| !s.is_empty());
            path.and_then(|s| file_size(&root.join(s)))
        };
        if let Some((w, h)) = size {
            out.insert(p.key.clone(), serde_json::json!(if side == "_w" { w } else { h }));
        }
    }
    out
}

/// A picture's or video's size as shown (looked up once per file and change).
fn file_size(path: &std::path::Path) -> Option<(u32, u32)> {
    use std::sync::{Mutex, OnceLock};
    type Sizes = Mutex<HashMap<(std::path::PathBuf, Option<std::time::SystemTime>), Option<(u32, u32)>>>;
    static C: OnceLock<Sizes> = OnceLock::new();
    let key = (path.to_path_buf(), std::fs::metadata(path).and_then(|m| m.modified()).ok());
    let c = C.get_or_init(Default::default);
    if let Some(s) = c.lock().unwrap().get(&key) {
        return *s;
    }
    let s = match MediaKind::of(path) {
        Some(MediaKind::Video) => crate::probe::media(path).ok().map(|m| (m.w, m.h)),
        _ => crate::probe::image_size(path).ok(),
    }
    .filter(|s| s.0 > 0 && s.1 > 0);
    c.lock().unwrap().insert(key, s);
    s
}

/// The template with these values put in. Param defaults become the values,
/// so planning the scene sets `p.` to them.
pub fn instantiate(raw: &Arc<Value>, inst: &Map<String, Value>, t: f32) -> Result<Scene> {
    let decl: Vec<Param> = match raw.get("params") {
        Some(p) => serde_json::from_value(p.clone()).map_err(|e| anyhow!("params: {e}"))?,
        None => vec![],
    };
    let values = resolve(&decl, inst, t);
    let mut v = (**raw).clone();
    if let Value::Object(m) = &mut v {
        for (k, x) in m.iter_mut() {
            if k != "params" {
                subst(x, &values);
            }
        }
        // the params now default to these values
        if let Some(Value::Array(ps)) = m.get_mut("params") {
            for p in ps {
                if let Some(k) = p.get("key").and_then(|k| k.as_str()).map(String::from) {
                    if let Some(val) = values.get(&k) {
                        p["default"] = val.clone();
                    }
                }
            }
        }
    }
    if let Some(Value::Array(ls)) = v.get_mut("layers") {
        // an image param left empty shows nothing; one set to a video plays it
        ls.retain(|l| !(l.get("type").is_some_and(|t| t == "image") && l.get("path").is_some_and(|p| p == "") && l.get("frames").is_none()));
        for l in ls {
            let video = l.get("path").and_then(|p| p.as_str()).is_some_and(|p| MediaKind::of(std::path::Path::new(p)) == Some(MediaKind::Video));
            if video && l.get("type").is_some_and(|t| t == "image") {
                l["type"] = "baked".into();
                if l.get("loop").is_none() {
                    l["loop"] = true.into();
                }
            }
        }
    }
    // a component is a cut-out: transparent unless it says otherwise
    if v.get("background").is_none() {
        if let Some(o) = v.as_object_mut() {
            o.insert("background".into(), serde_json::json!([0, 0, 0, 0]));
        }
    }
    // fields read once at load (sticker widths) may be expressions of the params
    let mut s: Scene = crate::expr::with_params(numeric(&values), || serde_json::from_value(v)).map_err(|e| anyhow!("{e} (after putting in the params)"))?;
    s.template = Some(raw.clone());
    Ok(s)
}

fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => {
            let f = n.as_f64().unwrap_or(0.0);
            if f.fract() == 0.0 && f.abs() < 1e15 {
                format!("{}", f as i64)
            } else {
                format!("{f}")
            }
        }
        other => other.to_string(),
    }
}

fn subst(v: &mut Value, values: &Map<String, Value>) {
    match v {
        Value::String(s) => {
            let t = s.trim();
            let whole = t.strip_prefix("{{").and_then(|x| x.strip_suffix("}}")).map(str::trim).unwrap_or(t);
            if let Some(k) = whole.strip_prefix("p.") {
                if !s.contains("}}{{") {
                    if let Some(val) = values.get(k) {
                        *v = val.clone();
                        return;
                    }
                }
            }
            if s.contains("{{") {
                let mut out = String::new();
                let mut rest = s.as_str();
                while let Some(a) = rest.find("{{") {
                    out += &rest[..a];
                    let Some(b) = rest[a..].find("}}") else {
                        out += &rest[a..];
                        rest = "";
                        break;
                    };
                    let key = rest[a + 2..a + b].trim();
                    match key.strip_prefix("p.").and_then(|k| values.get(k)) {
                        Some(val) => out += &text_of(val),
                        None => out += &rest[a..a + b + 2],
                    }
                    rest = &rest[a + b + 2..];
                }
                out += rest;
                *s = out;
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| subst(x, values)),
        Value::Object(m) => m.values_mut().for_each(|x| subst(x, values)),
        _ => {}
    }
}

/// A stable hash of resolved values (instances with equal values share a scene).
pub fn values_hash(values: &Map<String, Value>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_string(values).unwrap_or_default().hash(&mut h);
    h.finish()
}

/// Problems with an instance's params against the component's declaration.
pub fn check_instance(id: &str, decl: &[Param], inst: &Map<String, Value>) -> Vec<String> {
    let mut out = vec![];
    for (k, v) in inst {
        let Some(p) = decl.iter().find(|p| &p.key == k) else {
            out.push(format!("{id}: component has no param \"{k}\" (it has: {})", decl.iter().map(|p| p.key.as_str()).collect::<Vec<_>>().join(" ")));
            continue;
        };
        if let Err(e) = fits(p, v) {
            out.push(format!("{id}: param \"{k}\" = {v} {e}"));
        }
    }
    out
}

/// `cutout new component <name>`: a starting file with a few params.
pub fn scaffold(name: &str) -> String {
    let v = serde_json::json!({
        "width": 400, "height": 400, "fps": 30, "duration": 2,
        "background": [0, 0, 0, 0],
        "notes": format!("Component \"{name}\". Params are read as p.<key> in expressions and \"{{{{p.<key>}}}}\" in strings; preview with `cutout preview <this file> --frames 8 -o sheet.png`."),
        "params": [
            {"key": "color", "label": "Color", "type": "color", "default": [214, 52, 40, 255]},
            {"key": "size", "label": "Size", "type": "number", "default": 160, "min": 20, "max": 380},
            {"key": "speed", "label": "Spin speed", "type": "number", "default": 1, "min": 0, "max": 4},
            {"key": "label", "label": "Label", "type": "text", "default": "Hi"}
        ],
        "layers": [
            {"id": "body", "type": "shape", "path": "rect", "size": ["p.size", "p.size"], "radius": 24, "fill": "p.color",
             "transform": {"position": [200, 200], "rotation": "p.speed*lt*90", "scale": "1 + 0.06*sin(lt*6)"}},
            {"id": "label", "type": "text", "text": "{{p.label}}", "size": 56, "color": [255, 255, 255, 255],
             "transform": {"position": [200, 200]}}
        ]
    });
    serde_json::to_string_pretty(&v).unwrap() + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn instantiates_and_reads_params() {
        let raw: Value = serde_json::from_str(&scaffold("t")).unwrap();
        let raw = Arc::new(raw);
        let s = instantiate(&raw, &Map::new(), 0.0).unwrap();
        assert_eq!(s.params.len(), 4);
        let mut inst = Map::new();
        inst.insert("color".into(), serde_json::json!("#2050c8"));
        inst.insert("speed".into(), serde_json::json!([{"t": 0, "v": 0}, {"t": 2, "v": 4}]));
        inst.insert("label".into(), serde_json::json!("Yo"));
        let v = resolve(&s.params, &inst, 1.0);
        assert_eq!(v["color"], serde_json::json!([32, 80, 200, 255]));
        assert_eq!(v["speed"].as_f64().unwrap(), 2.0);
        let s2 = instantiate(&raw, &inst, 1.0).unwrap();
        let LayerKind::Text(tx) = &s2.layers[1].kind else { panic!() };
        assert_eq!(tx.text, "Yo");
        // expressions read p. from the table in effect
        let r = crate::expr::with_params(numeric(&v), || crate::expr::Expr::parse("p.speed*10").unwrap().eval(&crate::expr::vars_at(0.0)));
        assert_eq!(r, 20.0);
    }
    use crate::scene::LayerKind;
}
