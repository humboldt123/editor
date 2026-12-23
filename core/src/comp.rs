//! Comp layers: a nested scene, planned at the size it's shown and drawn like
//! any layer. Normally the backend renders the sub-plan into a texture (the
//! GPU offscreen, cached by the plan's content, so a paused or held comp costs
//! nothing); with a sticker or shadow the comp is rendered on the CPU and the
//! look baked in like any other texture.

use crate::assets::Assets;
use crate::media::{CompSpec, Edge};
use crate::plan::{self, Affine, DrawItem, EdgeDraw, FramePlan, Pose, ShadowDraw};
use crate::raster::Tex;
use crate::scene::Layer;
use anyhow::{anyhow, bail, Result};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

const MAX_DEPTH: usize = 8;

#[allow(clippy::too_many_arguments)]
pub(crate) fn item(layer: &Layer, spec: &CompSpec, index: usize, p: &Pose, view: &Affine, canvas: [u32; 2], assets: &mut Assets, t: f32, errors: &mut Vec<String>, stack: &mut Vec<PathBuf>) -> Result<Option<DrawItem>> {
    let raw = assets.resolve(&spec.path);
    let path = std::fs::canonicalize(&raw).map_err(|e| anyhow!("comp scene {}: {e}", raw.display()))?;
    if stack.contains(&path) {
        bail!("comp {} includes itself", spec.path);
    }
    if stack.len() >= MAX_DEPTH {
        bail!("comps nested more than {MAX_DEPTH} deep");
    }
    let (sub, mut child) = assets.take_comp(&path)?;
    // a component instance: the template with this layer's params at t
    let sub = match (&sub.template, spec.params.is_empty()) {
        (Some(raw), false) => {
            let given = crate::component::measured(&sub.params, &spec.params, &child.root, Some(canvas));
            let vals = crate::component::resolve(&sub.params, &given, t);
            instance(&path, raw, &vals, &given, t)?
        }
        _ => sub,
    };
    let size = [sub.width as f32, sub.height as f32];
    let m0 = view.then_after(&plan::local_to_canvas(p, size));
    // plan the sub-scene at the size it's shown (output px per sub-canvas px), in 1/32 steps
    let k = ((m0.det().abs().sqrt() * 32.0).ceil() / 32.0).clamp(1.0 / 32.0, 2.0);
    let fps = sub.fps.max(1.0);
    let ts = layer.local_time(t).unwrap_or(0.0);
    let ts = if spec.looped && sub.duration > 0.0 { ts.rem_euclid(sub.duration) } else { ts.clamp(0.0, (sub.duration - 0.5 / fps).max(0.0)) };
    let ts = (ts * fps + 1e-3).floor() / fps;
    child.loading = 0;
    let mut sub_errs = vec![];
    stack.push(path.clone());
    let sub_plan = plan::build_nested(&sub, &mut child, ts, k, true, &mut sub_errs, stack);
    stack.pop();
    let partial = child.loading > 0;
    assets.put_comp(&path, child);
    if partial {
        assets.loading += 1;
    }
    for e in sub_errs {
        errors.push(format!("in comp \"{}\": {e}", layer.id));
    }
    let (w, h) = (sub_plan.width, sub_plan.height);
    let mut key = format!("comp|{}|{w}x{h}|{:016x}", path.display(), plan_hash(&sub_plan));
    if partial {
        // still loading inside: never reuse this picture
        static N: AtomicU64 = AtomicU64::new(0);
        key += &format!("#partial{}", N.fetch_add(1, Ordering::Relaxed));
    }
    // a sticker, shadow or glow needs pixels to outline / blur: bake on the CPU
    let (tex, comp) = if layer.sticker.is_some() || layer.shadow.is_some() || layer.glow.is_some() || spec.radius > 0.0 || plan::needs_fx(layer) {
        key += &format!("|{}|r{}", serde_json::to_string(&(&layer.sticker, &layer.shadow, &layer.glow))?, spec.radius);
        (assets.comp_tex(layer, &key, &sub_plan, k, size, !partial), None)
    } else {
        (Arc::new(Tex { w, h, origin: [0.0, 0.0], size, levels: vec![], shadow: None, glow: None }), Some(Arc::new(sub_plan)))
    };
    // texture px -> layer px (the sub-scene canvas) -> output
    let pre = Affine::scale(size[0] / w as f32, size[1] / h as f32).then_after(&Affine::translate(-tex.origin[0], -tex.origin[1]));
    let m = m0.then_after(&pre);
    let Some(inv) = m.invert() else { return Ok(None) };
    // turned in 3D: the same perspective quad as any layer
    let Some((hm, shade)) = plan::turn(layer, p, view, size, &pre, tex.w as f32, tex.h as f32) else { return Ok(None) };
    let edge = (spec.edge != Edge::Transparent).then(|| EdgeDraw { mode: spec.edge, rect: [tex.origin[0], tex.origin[1], tex.origin[0] + w as f32, tex.origin[1] + h as f32] });
    let shadow = layer.shadow.as_ref().filter(|_| tex.shadow.is_some() && edge.is_none()).map(|s| ShadowDraw {
        offset: view.apply_vec([s.dx.eval(t), s.dy.eval(t)]),
        color: [s.color[0] as f32 / 255.0, s.color[1] as f32 / 255.0, s.color[2] as f32 / 255.0],
        alpha: s.alpha.eval(t).max(0.0),
    });
    let glow = layer.glow.as_ref().filter(|_| tex.glow.is_some() && edge.is_none()).map(|g| ShadowDraw { offset: [0.0, 0.0], color: g.color.map(|c| c as f32 / 255.0), alpha: g.alpha.eval(t).max(0.0) }).filter(|g| g.alpha > 0.0);
    Ok(Some(DrawItem {
        layer: index,
        key,
        lod: plan::lod_for(&inv),
        tex,
        m,
        inv,
        opacity: p.opacity,
        shadow,
        glow,
        blend: layer.blend,
        grade: layer.grade.as_ref().and_then(|g| g.at(t)),
        h: hm,
        shade,
        comp,
        edge,
        nearest: false,
    }))
}

/// A string's hash (texture keys).
pub fn str_hash(s: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// Everything that decides a plan's pixels, hashed: equal hashes draw the same frame.
pub fn plan_hash(p: &FramePlan) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let f = |h: &mut std::collections::hash_map::DefaultHasher, v: &[f32]| v.iter().for_each(|x| x.to_bits().hash(h));
    (p.width, p.height, p.grain_frame).hash(&mut h);
    f(&mut h, &[p.res, p.grain, p.vignette]);
    f(&mut h, &p.background);
    for it in &p.items {
        it.key.hash(&mut h);
        let m = it.m;
        f(&mut h, &[m.a, m.b, m.c, m.d, m.e, m.f, it.opacity, it.lod]);
        if let Some(g) = &it.grade {
            f(&mut h, g);
        }
        for s in it.shadow.iter().chain(&it.glow) {
            f(&mut h, &[s.offset[0], s.offset[1], s.color[0], s.color[1], s.color[2], s.alpha]);
        }
        (it.shadow.is_some(), it.glow.is_some(), it.blend.code().to_bits()).hash(&mut h);
        if let Some((hm, _)) = &it.h {
            f(&mut h, &hm.0);
        }
        f(&mut h, &[it.shade]);
        if let Some(e) = &it.edge {
            (e.mode as u8).hash(&mut h);
            f(&mut h, &e.rect);
        }
    }
    h.finish()
}

/// Instantiated components, by file and parameter values.
fn instance(path: &std::path::Path, raw: &Arc<serde_json::Value>, vals: &serde_json::Map<String, serde_json::Value>, inst: &serde_json::Map<String, serde_json::Value>, t: f32) -> Result<Arc<crate::scene::Scene>> {
    use std::cell::RefCell;
    use std::collections::HashMap;
    thread_local! {
        static CACHE: RefCell<HashMap<(PathBuf, u64), (Arc<serde_json::Value>, Arc<crate::scene::Scene>)>> = RefCell::new(HashMap::new());
    }
    let key = (path.to_path_buf(), crate::component::values_hash(vals));
    if let Some(s) = CACHE.with(|c| c.borrow().get(&key).filter(|e| Arc::ptr_eq(&e.0, raw)).map(|e| e.1.clone())) {
        return Ok(s);
    }
    let s = Arc::new(crate::component::instantiate(raw, inst, t)?);
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() > 256 {
            c.clear();
        }
        c.insert(key, (raw.clone(), s.clone()));
    });
    Ok(s)
}
