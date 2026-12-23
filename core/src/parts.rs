//! Parts: reusable bits of a scene (a speech bubble, a lower third, a
//! stamp) saved as JSON templates with a few parameters, inserted at the
//! playhead by the editor's Insert panel and `cutout insert-part`.
//!
//! ```json
//! {"name": "Stamp", "icon": "stamp", "description": "A rubber stamp slammed on",
//!  "params": [{"key": "text", "label": "Text", "type": "text", "default": "FAKE"},
//!             {"key": "ink", "type": "choice", "default": "red", "choices": [{"value": "red", "set": {"rgb": [214, 52, 40, 255]}}, "green"]}],
//!  "layers": [{"id": "stamp", "type": "text", "text": "{{text}}", "color": "{{rgb}}", "out": "{{hold+0.3}}", ...}],
//!  "sounds": [{"path": "assets/audio/sfx/thud.wav", "t": 0.05, "gain_db": -15}]}
//! ```
//!
//! Placeholders: a string that is exactly `"{{expr}}"` becomes the value
//! itself (a number, a color array); inside longer strings it is spliced in
//! as text. `expr` is a parameter key (or a variable a choice `set`s),
//! `key.len` (its length in characters) or `boxes:key` (the highlight boxes
//! stored for the image at `key`, see `highlight_boxes`), optionally followed
//! by `+ - * /` and a number. Layer directives, removed before the layer is
//! read: `"when": "key"` / `"unless": "key"` keep the layer only if the value
//! is (not) set; `"fit": {"w": 960, "h": 1100}` scales an image or video
//! (every scale key) to fit that box, with sticker widths in screen px.
//! Times are relative to the part's start; inserting shifts them to the
//! playhead, puts each layer on a new track and groups them in a folder.

use crate::library::{new_track, slug, Placement};
use crate::scene::{Layer, LayerKind, Scene};
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum ParamKind {
    #[default]
    Text,
    Choice,
    Image,
    Color,
    Number,
    Bool,
    /// A JSON array (mark boxes, points, gradient stops, highlight ranges).
    List,
}

/// A choice: a plain value, or one that also sets other variables.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum Choice {
    Plain(String),
    Full {
        value: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Map::is_empty")]
        set: Map<String, Value>,
    },
}

impl Choice {
    pub fn value(&self) -> &str {
        match self {
            Choice::Plain(v) => v,
            Choice::Full { value, .. } => value,
        }
    }
    pub fn label(&self) -> &str {
        match self {
            Choice::Plain(v) => v,
            Choice::Full { value, label, .. } => label.as_deref().unwrap_or(value),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Param {
    pub key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(rename = "type", default)]
    pub kind: ParamKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<Choice>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub default: Value,
    /// Image params: the folder (project-relative) to pick from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    /// Image params of components: a video will do too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub video: bool,
    /// Text params: edit in a multi-line box.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub multiline: bool,
    /// Number params: slider range (components).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f32>,
}

impl Param {
    pub fn label(&self) -> &str {
        if self.label.is_empty() {
            &self.key
        } else {
            &self.label
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Part {
    pub name: String,
    /// A Phosphor icon name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<Param>,
    /// It goes over the whole scene, on top of everything, wherever the playhead is.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub whole: bool,
    /// Layer templates, bottom to top.
    pub layers: Vec<Value>,
    /// Sound effects (scene `sounds` entries) at times relative to the part.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sounds: Vec<Value>,
}

/// Parameter values by key.
pub type Values = BTreeMap<String, Value>;

/// Parse a color: `#rrggbb`, `#rrggbbaa` or `r,g,b[,a]`.
pub fn parse_color(s: &str) -> Option<[u8; 4]> {
    let s = s.trim();
    if let Some(h) = s.strip_prefix('#') {
        let b = |i: usize| u8::from_str_radix(h.get(i..i + 2)?, 16).ok();
        return match h.len() {
            6 => Some([b(0)?, b(2)?, b(4)?, 255]),
            8 => Some([b(0)?, b(2)?, b(4)?, b(6)?]),
            _ => None,
        };
    }
    let v: Vec<u8> = s.trim_matches(|c| c == '[' || c == ']').split(',').map(|x| x.trim().parse::<u8>()).collect::<Result<_, _>>().ok()?;
    match v.len() {
        3 => Some([v[0], v[1], v[2], 255]),
        4 => Some([v[0], v[1], v[2], v[3]]),
        _ => None,
    }
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        Value::String(s) => !s.is_empty() && s != "none" && s != "false",
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn num(x: f64) -> Value {
    let r = (x * 10000.0).round() / 10000.0;
    if r.fract() == 0.0 && r.abs() < 1e15 {
        json!(r as i64)
    } else {
        json!(r)
    }
}

fn as_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Highlight boxes stored for an image: any `*highlights.json` in the image's
/// folder that has an entry under its file name (`{"card.png": [[x, y, w, h], …]}`).
pub fn highlight_boxes(root: &Path, image: &str) -> Vec<[f32; 4]> {
    let abs = root.join(image);
    let (Some(dir), Some(name)) = (abs.parent(), abs.file_name().map(|n| n.to_string_lossy().to_string())) else { return vec![] };
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().ends_with("highlights.json"))).collect();
    files.sort();
    // a reel's own file (subliminal_highlights.json) wins over the shared one
    files.sort_by_key(|p| p.file_name().is_some_and(|n| n == "highlights.json"));
    for f in files {
        let Ok(s) = std::fs::read_to_string(&f) else { continue };
        let Ok(v) = serde_json::from_str::<Value>(&s) else { continue };
        if let Some(b) = v.get(&name).and_then(|b| serde_json::from_value::<Vec<[f32; 4]>>(b.clone()).ok()) {
            if !b.is_empty() {
                return b;
            }
        }
    }
    vec![]
}

impl Part {
    pub fn load(path: &Path) -> Result<Part> {
        let s = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let v: Value = serde_json::from_str(&s).with_context(|| format!("parsing {}", path.display()))?;
        // a component file, or a part that's just a component reference: one comp layer
        if crate::component::is_component(&v) && v.get("width").is_some() {
            return Part::of_component(path, &v, None);
        }
        if let Some(c) = v.get("component").and_then(|c| c.as_str()) {
            let root = crate::scene::find_root(path);
            let beside = path.with_file_name(c);
            let cp = if beside.is_file() {
                beside
            } else if Path::new(c).is_absolute() { PathBuf::from(c) } else { root.join(c) };
            let cs = std::fs::read_to_string(&cp).with_context(|| format!("component {}", cp.display()))?;
            let cv: Value = serde_json::from_str(&cs).with_context(|| format!("parsing {}", cp.display()))?;
            let mut p = Part::of_component(&cp, &cv, Some(&v))?;
            if let Some(n) = v.get("name").and_then(|n| n.as_str()) {
                p.name = n.to_string();
            }
            return Ok(p);
        }
        let p: Part = serde_json::from_value(v).with_context(|| format!("parsing {}", path.display()))?;
        if p.layers.is_empty() {
            bail!("{}: a part needs at least one layer", path.display());
        }
        Ok(p)
    }

    /// A part that inserts the component at `path` as one comp layer, its
    /// params asked for in the Insert form and kept on the layer. `wrapper`
    /// is a part file `{"component": ..., "params": {key: default}, ...}`.
    pub fn of_component(path: &Path, comp: &Value, wrapper: Option<&Value>) -> Result<Part> {
        let mut params: Vec<Param> = serde_json::from_value(comp.get("params").cloned().unwrap_or(json!([]))).context("component params")?;
        if let Some(over) = wrapper.and_then(|w| w.get("params")).and_then(|p| p.as_object()) {
            for p in &mut params {
                if let Some(d) = over.get(&p.key) {
                    p.default = d.clone();
                }
            }
        }
        // sizes it's told, not asked for
        let all = params.clone();
        params.retain(|p| !crate::component::is_measured(&all, &p.key));
        let root = crate::scene::find_root(path);
        let rel = path.strip_prefix(&root).map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|_| path.to_string_lossy().to_string());
        let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "component".into());
        let (w, h) = (comp.get("width").and_then(|v| v.as_f64()).unwrap_or(400.0), comp.get("height").and_then(|v| v.as_f64()).unwrap_or(400.0));
        let dur = comp.get("duration").and_then(|v| v.as_f64()).unwrap_or(2.0);
        let mut inst = Map::new();
        for p in &params {
            inst.insert(p.key.clone(), json!(format!("{{{{{}}}}}", p.key)));
        }
        let mut layer = json!({"id": slug(&stem), "type": "comp", "path": rel, "loop": true, "params": inst, "out": dur,
            "transform": {"position": [w / 2.0, h / 2.0]}});
        if let Some(ex) = wrapper.and_then(|w| w.get("layer")).and_then(|l| l.as_object()) {
            for (k, v) in ex {
                layer[k] = v.clone();
            }
        }
        let desc = comp.get("notes").and_then(|n| n.as_str()).unwrap_or("").to_string();
        Ok(Part { name: wrapper.and_then(|w| w.get("name")).and_then(|n| n.as_str()).map(String::from).unwrap_or_else(|| stem.replace(['_', '-'], " ")), icon: Some(wrapper.and_then(|w| w.get("icon")).and_then(|n| n.as_str()).unwrap_or("cube").into()), description: wrapper.and_then(|w| w.get("description")).and_then(|n| n.as_str()).map(String::from).unwrap_or(desc), whole: false, params, layers: vec![layer], sounds: vec![] })
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(path, serde_json::to_string_pretty(self)? + "\n").with_context(|| format!("writing {}", path.display()))
    }

    pub fn param(&self, key: &str) -> Option<&Param> {
        self.params.iter().find(|p| p.key == key)
    }

    /// Every parameter at its default.
    pub fn defaults(&self) -> Values {
        let mut v = Values::new();
        for p in &self.params {
            let d = match (&p.default, p.kind) {
                (Value::Null, ParamKind::Choice) => p.choices.first().map_or(Value::Null, |c| json!(c.value())),
                (Value::Null, ParamKind::Number) => json!(0),
                (Value::Null, ParamKind::Color) => json!([255, 255, 255, 255]),
                (Value::Null, _) => json!(""),
                (d, _) => d.clone(),
            };
            v.insert(p.key.clone(), d);
        }
        v
    }

    /// A value typed on the command line (`key=value`).
    pub fn parse_value(&self, key: &str, s: &str) -> Result<Value> {
        let p = self.param(key).ok_or_else(|| anyhow!("{} has no parameter \"{key}\" (it has: {})", self.name, self.params.iter().map(|p| p.key.as_str()).collect::<Vec<_>>().join(", ")))?;
        Ok(match p.kind {
            ParamKind::Number => json!(s.trim().parse::<f64>().with_context(|| format!("{key}: \"{s}\" is not a number"))?),
            ParamKind::Color => json!(parse_color(s).ok_or_else(|| anyhow!("{key}: \"{s}\" is not a color (#rrggbb or r,g,b)"))?),
            ParamKind::Choice => {
                let c = p.choices.iter().find(|c| c.value().eq_ignore_ascii_case(s.trim()) || c.label().eq_ignore_ascii_case(s.trim()));
                json!(c.ok_or_else(|| anyhow!("{key}: \"{s}\" is not one of {}", p.choices.iter().map(|c| c.value()).collect::<Vec<_>>().join(", ")))?.value())
            }
            _ => json!(s.replace("\\n", "\n")),
        })
    }

    /// Values plus the variables the chosen choices set; colors given as
    /// strings become arrays, numbers given as strings become numbers.
    pub fn vars(&self, values: &Values) -> Values {
        let mut v = self.defaults();
        for (k, x) in values {
            v.insert(k.clone(), x.clone());
        }
        for p in &self.params {
            let Some(x) = v.get(&p.key).cloned() else { continue };
            match p.kind {
                ParamKind::Color => {
                    if let Some(c) = x.as_str().and_then(parse_color) {
                        v.insert(p.key.clone(), json!(c));
                    }
                }
                ParamKind::Number => {
                    if let Some(n) = x.as_str().and_then(|s| s.trim().parse::<f64>().ok()) {
                        v.insert(p.key.clone(), num(n));
                    }
                }
                ParamKind::Choice => {
                    if let Some(Choice::Full { set, .. }) = p.choices.iter().find(|c| Some(c.value()) == x.as_str()) {
                        for (k, y) in set {
                            if !values.contains_key(k) || self.param(k).is_none() {
                                v.insert(k.clone(), y.clone());
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        v
    }

    /// The part's layers and sounds with parameters filled in, times shifted
    /// by `t` (layer ids are the templates' own; not yet unique).
    pub fn instantiate(&self, values: &Values, root: &Path, t: f32) -> Result<(Vec<Layer>, Vec<crate::mix::Sound>)> {
        let vars = self.vars(values);
        let cx = Cx { vars: &vars, root };
        let mut layers = vec![];
        for (n, tpl) in self.layers.iter().enumerate() {
            let mut v = tpl.clone();
            let Some(obj) = v.as_object_mut() else { bail!("{}: layer {} is not an object", self.name, n + 1) };
            let when = obj.remove("when");
            let unless = obj.remove("unless");
            let gate = |g: &Option<Value>| -> Result<Option<bool>> {
                match g {
                    // an unknown name counts as unset
                    Some(Value::String(k)) => Ok(Some(cx.eval(k.trim_start_matches("{{").trim_end_matches("}}")).is_ok_and(|x| truthy(&x)))),
                    Some(other) => Ok(Some(truthy(other))),
                    None => Ok(None),
                }
            };
            if gate(&when)? == Some(false) || gate(&unless)? == Some(true) {
                continue;
            }
            let fit = obj.remove("fit");
            let mut v = cx.subst(v).with_context(|| format!("{}: layer {}", self.name, n + 1))?;
            let obj = v.as_object_mut().unwrap();
            if !obj.contains_key("id") {
                obj.insert("id".into(), json!(slug(&self.name)));
            }
            // a highlight without boxes (the card has none stored) draws nothing
            if let Some(Value::Array(marks)) = obj.get_mut("marks") {
                marks.retain(|m| m.get("boxes").map_or(true, |b| b.as_array().is_some_and(|a| !a.is_empty())));
                if marks.is_empty() {
                    obj.remove("marks");
                }
            }
            shift_layer_json(&mut v, t as f64);
            let mut l: Layer = serde_json::from_value(v).with_context(|| format!("{}: layer {}", self.name, n + 1))?;
            if let Some(f) = fit {
                apply_fit(&mut l, &f, root)?;
            }
            layers.push(l);
        }
        let mut sounds = vec![];
        for s in &self.sounds {
            let mut v = cx.subst(s.clone())?;
            if let Some(x) = v.get_mut("t") {
                *x = num(x.as_f64().unwrap_or(0.0) + t as f64);
            }
            sounds.push(serde_json::from_value(v).with_context(|| format!("{}: sound", self.name))?);
        }
        Ok((layers, sounds))
    }
}

struct Cx<'a> {
    vars: &'a Values,
    root: &'a Path,
}

impl Cx<'_> {
    /// `key`, `key.len`, `boxes:key`, each optionally `<op> number`.
    fn eval(&self, expr: &str) -> Result<Value> {
        let e = expr.trim();
        let is_op = |c: char| matches!(c, '+' | '-' | '*' | '/');
        let cut = e.char_indices().skip(1).find(|(_, c)| is_op(*c)).map_or(e.len(), |(i, _)| i);
        let term = e[..cut].trim();
        // then `op number` pairs, applied left to right
        let mut ops = vec![];
        let mut rest = e[cut..].trim();
        while let Some(c) = rest.chars().next() {
            let body = rest[1..].trim_start();
            let n = body.char_indices().skip(1).find(|(_, c)| is_op(*c)).map_or(body.len(), |(i, _)| i);
            let b = body[..n].trim().parse::<f64>().map_err(|_| anyhow!("{{{{{e}}}}}: expected a number after {c}"))?;
            ops.push((c, b));
            rest = body[n..].trim();
        }
        let get = |k: &str| self.vars.get(k).cloned().ok_or_else(|| anyhow!("{{{{{e}}}}}: no parameter \"{k}\""));
        let v = if let Some(k) = term.strip_prefix("boxes:") {
            json!(highlight_boxes(self.root, &as_text(&get(k.trim())?)))
        } else if let Some(k) = term.strip_suffix(".len") {
            json!(as_text(&get(k)?).chars().count())
        } else {
            get(term)?
        };
        if ops.is_empty() {
            return Ok(v);
        }
        let mut a = v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())).ok_or_else(|| anyhow!("{{{{{e}}}}}: {term} is not a number"))?;
        for (c, b) in ops {
            a = match c {
                '+' => a + b,
                '-' => a - b,
                '*' => a * b,
                _ => a / b,
            };
        }
        Ok(num(a))
    }

    fn subst(&self, v: Value) -> Result<Value> {
        Ok(match v {
            Value::String(s) => {
                let t = s.trim();
                if t.starts_with("{{") && t.ends_with("}}") && t.matches("{{").count() == 1 {
                    return self.eval(&t[2..t.len() - 2]);
                }
                let mut out = String::new();
                let mut rest = s.as_str();
                while let Some(i) = rest.find("{{") {
                    let Some(j) = rest[i..].find("}}") else { break };
                    out += &rest[..i];
                    out += &as_text(&self.eval(&rest[i + 2..i + j])?);
                    rest = &rest[i + j + 2..];
                }
                out += rest;
                Value::String(out)
            }
            Value::Array(a) => Value::Array(a.into_iter().map(|x| self.subst(x)).collect::<Result<_>>()?),
            Value::Object(o) => Value::Object(o.into_iter().map(|(k, x)| Ok((k, self.subst(x)?))).collect::<Result<_>>()?),
            other => other,
        })
    }
}

/// Shift every time in a layer's JSON by d: `in`/`out`, keyframes (objects
/// with `t` and `v`), `shake` hits and caption `clears` and `breaks`.
pub fn shift_layer_json(v: &mut Value, d: f64) {
    if let Some(o) = v.as_object_mut() {
        let tin = o.get("in").and_then(|x| x.as_f64()).unwrap_or(0.0);
        o.insert("in".into(), num(tin + d));
        if let Some(x) = o.get("out").and_then(|x| x.as_f64()) {
            o.insert("out".into(), num(x + d));
        }
        if let Some(Value::Array(sh)) = o.get_mut("shake") {
            for s in sh {
                if let Some(x) = s.get("t").and_then(|x| x.as_f64()) {
                    s["t"] = num(x + d);
                }
            }
        }
        for key in ["clears", "breaks"] {
            if let Some(Value::Array(cl)) = o.get_mut(key) {
                for c in cl.iter_mut() {
                    if let Some(x) = c.as_f64() {
                        *c = num(x + d);
                    }
                }
            }
        }
        if o.get("in").and_then(|x| x.as_f64()) == Some(0.0) {
            o.remove("in");
        }
    }
    shift_keys(v, d);
}

fn shift_keys(v: &mut Value, d: f64) {
    match v {
        Value::Object(o) => {
            if o.contains_key("v") {
                if let Some(x) = o.get("t").and_then(|x| x.as_f64()) {
                    o.insert("t".into(), num(x + d));
                }
            }
            for (k, x) in o.iter_mut() {
                if k != "shake" {
                    shift_keys(x, d);
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| shift_keys(x, d)),
        _ => {}
    }
}

/// Scale an image (or video) layer to fit `{"w", "h"}` screen px: every scale
/// key is multiplied, and the sticker edge (given in screen px) divided.
fn apply_fit(l: &mut Layer, fit: &Value, root: &Path) -> Result<()> {
    let bw = fit.get("w").and_then(|x| x.as_f64()).map(|x| x as f32);
    let bh = fit.get("h").and_then(|x| x.as_f64()).map(|x| x as f32);
    let (w, h) = match &l.kind {
        LayerKind::Image(s) => match s.crop {
            Some(c) => (c[2], c[3]),
            None => {
                let (w, h) = crate::probe::image_size(&root.join(&s.path))?;
                (w as f32, h as f32)
            }
        },
        LayerKind::Baked(s) => match crate::library::probe_video(&root.join(&s.path)) {
            Some((w, h, _, _)) => (w, h),
            None => return Ok(()),
        },
        _ => return Ok(()),
    };
    let f = match (bw, bh) {
        (Some(a), Some(b)) => (a / w).min(b / h),
        (Some(a), None) => a / w,
        (None, Some(b)) => b / h,
        _ => return Ok(()),
    };
    for k in &mut l.transform.scale.keys {
        k.v = (k.v * f * 10000.0).round() / 10000.0;
    }
    if let Some(s) = &mut l.sticker {
        s.width = (s.width / f * 10.0).round() / 10.0;
        s.rough = (s.rough / f * 10.0).round() / 10.0;
    }
    Ok(())
}

/// The parts that come with the app, in any project: (file, contents).
const BUILTIN: &[(&str, &str)] = &[
    ("window.json", include_str!("../parts/window.json")),
    ("finish.json", include_str!("../parts/finish.json")),
    ("components/window.json", include_str!("../parts/components/window.json")),
];

/// Where they're kept as files (rewritten when the app has newer ones).
pub fn builtin_dir() -> Option<&'static Path> {
    static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let dir = PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support/cutout/parts");
        for (name, text) in BUILTIN {
            let p = dir.join(name);
            if std::fs::read_to_string(&p).is_ok_and(|s| s == *text) {
                continue;
            }
            std::fs::create_dir_all(p.parent()?).ok()?;
            // (another copy of the app may be reading it)
            let tmp = p.with_extension(format!("tmp{}", std::process::id()));
            std::fs::write(&tmp, text).ok()?;
            std::fs::rename(&tmp, &p).ok()?;
        }
        Some(dir)
    })
    .as_deref()
}

/// A built-in component is copied into the project that uses it (once; a copy
/// that's there may have been changed), so the project works without the app's.
fn bring_builtin(path: &str, root: &Path) -> Result<Option<String>> {
    let from = root.join(path);
    let Some(name) = builtin_dir().and_then(|d| from.strip_prefix(d.join("components")).ok()) else { return Ok(None) };
    let dir = if root.join(crate::library::COMPONENTS_DIR).is_dir() { crate::library::COMPONENTS_DIR } else { "components" };
    let rel = format!("{dir}/{}", name.display());
    let to = root.join(&rel);
    if !to.exists() {
        std::fs::create_dir_all(to.parent().unwrap())?;
        std::fs::copy(&from, &to).with_context(|| format!("copying to {}", to.display()))?;
    }
    Ok(Some(rel))
}

/// Insert a part at `place.t`: new tracks above `place.above` (bottom layer
/// lowest), unique ids, one folder group named after the part when it has
/// more than one layer. Returns the new layers' indices.
pub fn insert_part(scene: &mut Scene, root: &Path, part: &Part, values: &Values, place: &Placement) -> Result<Vec<usize>> {
    let t = if part.whole { 0.0 } else { (place.t * 1000.0).round() / 1000.0 };
    let (layers, sounds) = part.instantiate(values, root, t)?;
    if layers.is_empty() && sounds.is_empty() {
        bail!("{}: nothing to insert with these settings", part.name);
    }
    let group = (layers.len() > 1).then(|| {
        let taken = |g: &str| scene.layers.iter().any(|l| l.group.as_deref() == Some(g));
        if !taken(&part.name) {
            part.name.clone()
        } else {
            (2..).map(|i| format!("{} {i}", part.name)).find(|g| !taken(g)).unwrap()
        }
    });
    let mut above = place.above.filter(|_| !part.whole);
    let mut out = vec![];
    for mut l in layers {
        if let LayerKind::Comp(c) = &mut l.kind {
            if let Some(rel) = bring_builtin(&c.path, root)? {
                c.path = rel;
                l.transform.position = crate::anim::Track::constant([scene.width as f32 / 2.0, scene.height as f32 / 2.0]);
            }
        }
        l.id = scene.fresh_id(&l.id);
        let tr = new_track(scene, above);
        l.track = Some(tr);
        above = Some(tr);
        l.group = group.clone();
        scene.layers.push(l);
        out.push(scene.layers.len() - 1);
    }
    scene.sounds.extend(sounds);
    scene.sounds.sort_by(|a, b| a.t.total_cmp(&b.t));
    Ok(out)
}

/// A part made from clips of a scene: times relative to the earliest clip,
/// each text layer's text a parameter.
pub fn part_from_layers(scene: &Scene, idx: &[usize], name: &str) -> Result<Part> {
    let mut idx: Vec<usize> = idx.iter().copied().filter(|&i| i < scene.layers.len()).collect();
    idx.sort_by_key(|&i| (scene.track_of(i), i));
    idx.dedup();
    if idx.is_empty() {
        bail!("select some clips first");
    }
    let t0 = idx.iter().map(|&i| scene.layers[i].t_in).fold(f32::INFINITY, f32::min);
    let mut params: Vec<Param> = vec![];
    let mut layers = vec![];
    for &i in &idx {
        let l = &scene.layers[i];
        let mut v = serde_json::to_value(l)?;
        let o = v.as_object_mut().unwrap();
        for k in ["track", "group", "hidden", "locked"] {
            o.remove(k);
        }
        if let LayerKind::Text(tx) = &l.kind {
            if tx.lines.is_empty() && !tx.text.is_empty() && !tx.text.contains("{{") {
                let base = slug(&l.id);
                let key = if params.iter().any(|p| p.key == base) { (2..).map(|n| format!("{base}_{n}")).find(|k| !params.iter().any(|p| &p.key == k)).unwrap() } else { base };
                params.push(Param { key: key.clone(), label: format!("Text ({})", l.id), kind: ParamKind::Text, min: None, max: None, choices: vec![], default: json!(tx.text), dir: None, video: false, multiline: tx.text.contains('\n') });
                o.insert("text".into(), json!(format!("{{{{{key}}}}}")));
            }
        }
        shift_layer_json(&mut v, -(t0 as f64));
        layers.push(v);
    }
    Ok(Part { name: name.trim().to_string(), icon: None, description: String::new(), whole: false, params, layers, sounds: vec![] })
}

/// A file name for a new part in `dir` that isn't taken.
pub fn new_part_path(dir: &Path, name: &str) -> PathBuf {
    let base = slug(name);
    let p = dir.join(format!("{base}.json"));
    if !p.exists() {
        return p;
    }
    (2..).map(|i| dir.join(format!("{base}_{i}.json"))).find(|p| !p.exists()).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part() -> Part {
        serde_json::from_value(json!({
            "name": "Stamp",
            "params": [
                {"key": "text", "type": "text", "default": "FAKE"},
                {"key": "ink", "type": "choice", "default": "red", "choices": [{"value": "red", "set": {"rgb": [214, 52, 40, 255]}}, {"value": "green", "set": {"rgb": [70, 200, 110, 255]}}]},
                {"key": "hold", "type": "number", "default": 2}
            ],
            "layers": [
                {"id": "stamp", "type": "text", "text": "{{text}}!", "color": "{{rgb}}", "out": "{{hold+0.3}}", "size": "{{text.len*10+0.5-0.5}}",
                 "transform": {"position": [540, 900], "scale": [{"t": 0, "v": 1.6, "ease": "out"}, {"t": 0.18, "v": 1}]},
                 "shake": [{"t": 0.18, "amp": 10}]},
                {"id": "glint", "when": "glint", "type": "solid", "color": [255, 255, 255, 255], "size": [10, 10]},
                {"id": "under", "unless": "glint", "type": "solid", "color": "{{rgb}}", "size": [10, 10]}
            ],
            "sounds": [{"path": "assets/audio/sfx/thud.wav", "t": 0.05, "gain_db": -15}]
        }))
        .unwrap()
    }

    #[test]
    fn built_in_parts() {
        let root = std::env::temp_dir().join(format!("cutout-builtin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("assets")).unwrap();
        image::RgbImage::new(300, 400).save(root.join("assets/tall.png")).unwrap();
        for (name, text) in BUILTIN {
            serde_json::from_str::<Value>(text).unwrap_or_else(|e| panic!("{name}: {e}"));
        }
        // every effect the finish names is one there is
        let fin: Part = serde_json::from_str(BUILTIN[1].1).unwrap();
        for e in fin.layers[0]["effects"].as_array().unwrap() {
            assert!(crate::fx::EFFECTS.iter().any(|d| e["type"] == d.name), "{e}");
        }
        let mut s: Scene = serde_json::from_str(r#"{"width": 1920, "height": 1080, "duration": 9, "layers": [{"id": "a", "type": "solid", "color": [0,0,0,255], "size": [9,9], "track": 0}, {"id": "b", "type": "solid", "color": [0,0,0,255], "size": [9,9], "track": 1}]}"#).unwrap();
        let i = insert_part(&mut s, &root, &fin, &Values::from([("strength".into(), json!(0.4))]), &Placement { t: 3.0, above: Some(0), ..Default::default() }).unwrap()[0];
        assert_eq!((s.layers[i].t_in, s.layers[i].end(9.0), s.track_of(i), s.layers[i].transform.opacity.eval(0.0)), (0.0, 9.0, 2, 0.4f32));

        // the window's own file, measured: 300x400 at 60% of 1080 high, the bar and the shadow's room around it
        let raw = std::sync::Arc::new(serde_json::from_str::<Value>(BUILTIN[2].1).unwrap());
        let decl: Vec<Param> = serde_json::from_value(raw["params"].clone()).unwrap();
        let size = |inst: Value| {
            let m = crate::component::measured(&decl, inst.as_object().unwrap(), &root, Some([1920, 1080]));
            let w = crate::component::instantiate(&raw, &m, 0.0).unwrap();
            (w.width, w.height, w.layers.iter().find(|l| l.id == "content").map(|l| l.type_name()))
        };
        assert_eq!(size(json!({"content": "assets/tall.png"})), (486 + 120, 648 + 54 + 120, Some("image")));
        assert_eq!(size(json!({"content": "assets/tall.png", "max": 1})), (1920 + 120, 1080 + 120, Some("image")));
        // a video plays in the same place; nothing chosen is an empty window
        assert_eq!(size(json!({"content": "assets/gone.mp4"})).2, Some("baked"));
        assert_eq!(size(json!({})).2, None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn substitutes_and_shifts() {
        let p = part();
        let mut vals = Values::new();
        vals.insert("ink".into(), p.parse_value("ink", "Green").unwrap());
        vals.insert("hold".into(), p.parse_value("hold", "3").unwrap());
        let (layers, sounds) = p.instantiate(&vals, Path::new("/nonexistent"), 2.0).unwrap();
        assert_eq!(layers.len(), 2, "the `when` layer is dropped");
        let l = &layers[0];
        let LayerKind::Text(tx) = &l.kind else { panic!() };
        assert_eq!(tx.text, "FAKE!");
        assert_eq!(tx.color, [70, 200, 110, 255]);
        assert_eq!(tx.size.eval(0.0), 40.0);
        assert_eq!(l.t_in, 2.0);
        assert!((l.t_out.unwrap() - 5.3).abs() < 1e-4);
        assert_eq!(l.transform.scale.keys.iter().map(|k| k.t).collect::<Vec<_>>(), vec![2.0, 2.18]);
        assert!((l.shake[0].t - 2.18).abs() < 1e-5);
        assert!((sounds[0].t - 2.05).abs() < 1e-5);
        assert!(p.parse_value("ink", "blue").is_err());
        assert_eq!(parse_color("#ff8000"), Some([255, 128, 0, 255]));
        assert_eq!(parse_color("1, 2, 3, 4"), Some([1, 2, 3, 4]));
    }

    #[test]
    fn inserts_grouped_and_round_trips() {
        let mut s: Scene = serde_json::from_str(r#"{"duration": 8, "layers": [{"id": "stamp", "type": "solid", "color": [0,0,0,255], "size": [10,10]}]}"#).unwrap();
        let p = part();
        let idx = insert_part(&mut s, Path::new("/nonexistent"), &p, &Values::new(), &Placement { t: 1.0, above: Some(0), ..Default::default() }).unwrap();
        assert_eq!(idx, vec![1, 2]);
        assert_eq!(s.layers[1].id, "stamp_2");
        assert_eq!(s.layers[1].track, Some(1));
        assert_eq!(s.layers[2].track, Some(2));
        assert_eq!(s.layers[1].group.as_deref(), Some("Stamp"));
        assert_eq!(s.sounds.len(), 1);
        // again: a second folder
        let idx2 = insert_part(&mut s, Path::new("/nonexistent"), &p, &Values::new(), &Placement { t: 4.0, above: None, ..Default::default() }).unwrap();
        assert_eq!(s.layers[idx2[0]].group.as_deref(), Some("Stamp 2"));
        // save the first insert back as a part: times start at 0, text is a param
        let back = part_from_layers(&s, &idx, "Again").unwrap();
        assert_eq!(back.params.len(), 1);
        assert_eq!(back.params[0].default, json!("FAKE!"));
        let (ls, _) = back.instantiate(&Values::new(), Path::new("/nonexistent"), 0.0).unwrap();
        assert_eq!(ls[0].t_in, 0.0);
        assert_eq!(ls[0].transform.scale.keys[0].t, 0.0);
        let LayerKind::Text(tx) = &ls[0].kind else { panic!() };
        assert_eq!(tx.text, "FAKE!");
        assert!(ls[0].track.is_none() && ls[0].group.is_none());
    }
}
