//! Scene + time -> a flat list of textured quads to draw. Both backends draw
//! exactly this list, so geometry, order and opacity can never disagree.

use crate::anim::Vec2;
use crate::assets::Assets;
use crate::raster::Tex;
use crate::scene::{Layer, LayerKind, Prop, Scene};
use anyhow::Result;
use std::path::PathBuf;
use std::sync::Arc;

pub use crate::media::Edge;

/// 2D affine map: x' = a x + b y + c, y' = d x + e y + f.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl Affine {
    pub const IDENTITY: Affine = Affine { a: 1.0, b: 0.0, c: 0.0, d: 0.0, e: 1.0, f: 0.0 };
    pub fn translate(x: f32, y: f32) -> Affine {
        Affine { c: x, f: y, ..Self::IDENTITY }
    }
    pub fn scale(sx: f32, sy: f32) -> Affine {
        Affine { a: sx, e: sy, ..Self::IDENTITY }
    }
    /// Clockwise degrees on a y-down screen.
    pub fn rotate(deg: f32) -> Affine {
        let (s, c) = deg.to_radians().sin_cos();
        Affine { a: c, b: -s, c: 0.0, d: s, e: c, f: 0.0 }
    }
    /// self ∘ o (apply o first).
    pub fn then_after(&self, o: &Affine) -> Affine {
        Affine {
            a: self.a * o.a + self.b * o.d,
            b: self.a * o.b + self.b * o.e,
            c: self.a * o.c + self.b * o.f + self.c,
            d: self.d * o.a + self.e * o.d,
            e: self.d * o.b + self.e * o.e,
            f: self.d * o.c + self.e * o.f + self.f,
        }
    }
    pub fn apply(&self, p: Vec2) -> Vec2 {
        [self.a * p[0] + self.b * p[1] + self.c, self.d * p[0] + self.e * p[1] + self.f]
    }
    pub fn apply_vec(&self, v: Vec2) -> Vec2 {
        [self.a * v[0] + self.b * v[1], self.d * v[0] + self.e * v[1]]
    }
    pub fn det(&self) -> f32 {
        self.a * self.e - self.b * self.d
    }
    pub fn invert(&self) -> Option<Affine> {
        let det = self.det();
        if det.abs() < 1e-12 {
            return None;
        }
        let id = 1.0 / det;
        Some(Affine {
            a: self.e * id,
            b: -self.b * id,
            c: (self.b * self.f - self.e * self.c) * id,
            d: -self.d * id,
            e: self.a * id,
            f: (self.d * self.c - self.a * self.f) * id,
        })
    }
}

/// Projective map (row-major 3x3): [x' y' w'] = H [x y 1], then divide by w'.
/// Used instead of the affine for layers turned in 3D (yaw/pitch).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Homog(pub [f32; 9]);

impl Homog {
    pub fn from_affine(a: &Affine) -> Homog {
        Homog([a.a, a.b, a.c, a.d, a.e, a.f, 0.0, 0.0, 1.0])
    }
    /// self ∘ o (apply o first).
    pub fn then_after(&self, o: &Homog) -> Homog {
        let (a, b) = (&self.0, &o.0);
        let mut r = [0.0; 9];
        for i in 0..3 {
            for j in 0..3 {
                r[i * 3 + j] = (0..3).map(|k| a[i * 3 + k] as f64 * b[k * 3 + j] as f64).sum::<f64>() as f32;
            }
        }
        Homog(r)
    }
    pub fn apply3(&self, p: Vec2) -> [f32; 3] {
        let m = &self.0;
        [m[0] * p[0] + m[1] * p[1] + m[2], m[3] * p[0] + m[4] * p[1] + m[5], m[6] * p[0] + m[7] * p[1] + m[8]]
    }
    /// None when the point lands behind the eye (w' <= 0).
    pub fn apply(&self, p: Vec2) -> Option<Vec2> {
        let q = self.apply3(p);
        (q[2] > 1e-9).then(|| [q[0] / q[2], q[1] / q[2]])
    }
    pub fn invert(&self) -> Option<Homog> {
        let m: Vec<f64> = self.0.iter().map(|&v| v as f64).collect();
        let c = [
            m[4] * m[8] - m[5] * m[7],
            m[2] * m[7] - m[1] * m[8],
            m[1] * m[5] - m[2] * m[4],
            m[5] * m[6] - m[3] * m[8],
            m[0] * m[8] - m[2] * m[6],
            m[2] * m[3] - m[0] * m[5],
            m[3] * m[7] - m[4] * m[6],
            m[1] * m[6] - m[0] * m[7],
            m[0] * m[4] - m[1] * m[3],
        ];
        let det = m[0] * c[0] + m[1] * c[3] + m[2] * c[6];
        if det.abs() < 1e-12 {
            return None;
        }
        Some(Homog(c.map(|v| (v / det) as f32)))
    }
    /// Mip level at output px p for this output->texture map: log2 of the
    /// longer texture-space step per output px (the same sum the shader does).
    pub fn lod_at(&self, p: Vec2) -> f32 {
        let m = &self.0;
        let q = self.apply3(p);
        let iw = 1.0 / q[2];
        let (u, v) = (q[0] * iw, q[1] * iw);
        let dx = [(m[0] - u * m[6]) * iw, (m[3] - v * m[6]) * iw];
        let dy = [(m[1] - u * m[7]) * iw, (m[4] - v * m[7]) * iw];
        let l = (dx[0] * dx[0] + dx[1] * dx[1]).max(dy[0] * dy[0] + dy[1] * dy[1]);
        (0.5 * l.max(1e-12).log2()).max(0.0)
    }
}

/// A layer's animated transform values at one time, wobble and shake included.
#[derive(Clone, Copy, Debug)]
pub struct Pose {
    pub position: Vec2,
    pub scale: f32,
    /// Per-axis stretch on top of `scale` ([1, 1] when uniform).
    pub scale_xy: Vec2,
    pub rotation: f32,
    pub anchor: Vec2,
    pub opacity: f32,
    pub z: f32,
    /// Degrees, 3D turn about the vertical / horizontal axis through the anchor.
    pub yaw: f32,
    pub pitch: f32,
}

pub fn pose(layer: &Layer, t: f32) -> Pose {
    // expressions see this layer's own in-time and length
    let sc = crate::expr::scope();
    let dur = layer.t_out.map_or(sc.scene_dur - layer.t_in, |o| o - layer.t_in);
    crate::expr::with_scope(crate::expr::Scope { layer_in: layer.t_in, dur, ..sc }, || pose_raw(layer, t))
}

fn pose_raw(layer: &Layer, t: f32) -> Pose {
    let tr = &layer.transform;
    let mut p = Pose {
        position: tr.position.eval(t),
        scale: tr.scale.eval(t),
        scale_xy: tr.scale_xy.as_ref().map_or([1.0, 1.0], |s| s.eval(t)),
        rotation: tr.rotation.eval(t),
        anchor: tr.anchor.eval(t),
        opacity: tr.opacity.eval(t),
        z: tr.z.eval(t),
        yaw: tr.yaw.eval(t),
        pitch: tr.pitch.eval(t),
    };
    for w in &layer.wobble {
        let v = w.at(t);
        match w.prop {
            Prop::X => p.position[0] += v,
            Prop::Y => p.position[1] += v,
            Prop::Rotation => p.rotation += v,
            Prop::Scale => p.scale += v,
            Prop::Opacity => p.opacity += v,
        }
    }
    for s in &layer.shake {
        let o = s.offset(t);
        p.position[0] += o[0];
        p.position[1] += o[1];
    }
    p.opacity = p.opacity.clamp(0.0, 1.0);
    p
}

/// The pose including `follow` (needs the scene to find the path layer).
pub fn pose_in(scene: &Scene, layer: &Layer, t: f32) -> Pose {
    // called from outside a plan (the editor's handles): a component's params still apply
    if !scene.params.is_empty() && crate::expr::params_unset() {
        return crate::component::with_scene_params(scene, t, || pose_follow(scene, layer, t));
    }
    pose_follow(scene, layer, t)
}

fn pose_follow(scene: &Scene, layer: &Layer, t: f32) -> Pose {
    let mut p = pose(layer, t);
    if let Some(f) = &layer.follow {
        follow(scene, layer, f, &mut p, t);
    }
    p
}

fn follow(scene: &Scene, layer: &Layer, f: &crate::fx::Follow, p: &mut Pose, t: f32) {
    let sc = crate::expr::scope();
    let dur = layer.t_out.map_or(sc.scene_dur - layer.t_in, |o| o - layer.t_in);
    let prog = crate::expr::with_scope(crate::expr::Scope { layer_in: layer.t_in, dur, ..sc }, || f.progress.eval(t));
    let frac = if f.looped { prog.rem_euclid(1.0) } else { prog.clamp(0.0, 1.0) };
    let mut pts: Vec<Vec2> = match &f.path {
        crate::fx::FollowPath::Points(v) => v.clone(),
        crate::fx::FollowPath::Layer(id) => {
            let Some(pl) = scene.layer(id).filter(|pl| pl.id != layer.id) else { return };
            let LayerKind::Shape(sh) = &pl.kind else { return };
            let at = crate::expr::with_scope(layer_scope(scene, pl, 0, 1), || sh.at(t));
            let Some(mut poly) = crate::shape::outline(&at).into_iter().next() else { return };
            use crate::shape::PathKind as K;
            if matches!(sh.path, K::Rect | K::Ellipse | K::Polygon) || sh.closed {
                if let Some(first) = poly.first().copied() {
                    poly.push(first);
                }
            }
            let pp = crate::expr::with_scope(layer_scope(scene, pl, 0, 1), || pose(pl, t));
            let m = layer_to_canvas(scene, pl, &pp, at.size, t);
            poly.iter().map(|q| m.apply(*q)).collect()
        }
    };
    if f.closed && matches!(f.path, crate::fx::FollowPath::Points(_)) {
        if let Some(first) = pts.first().copied() {
            pts.push(first);
        }
    }
    let Some((mut pt, ang)) = crate::fx::along(&pts, frac) else { return };
    let mut ang = ang;
    if layer.parent.is_some() {
        let (pf, _) = parent_frame(scene, layer, t);
        if let Some(inv) = pf.invert() {
            pt = inv.apply(pt);
            let d = inv.apply_vec([ang.to_radians().cos(), ang.to_radians().sin()]);
            ang = d[1].atan2(d[0]).to_degrees();
        }
    }
    p.position = pt;
    if f.orient {
        p.rotation += ang;
    }
}

/// Layer-local px (0..size) -> canvas px.
pub fn local_to_canvas(p: &Pose, size: Vec2) -> Affine {
    Affine::translate(p.position[0], p.position[1])
        .then_after(&Affine::rotate(p.rotation))
        .then_after(&Affine::scale(p.scale * p.scale_xy[0], p.scale * p.scale_xy[1]))
        .then_after(&Affine::translate(-p.anchor[0] * size[0], -p.anchor[1] * size[1]))
}

/// Is the layer turned in 3D at this pose?
pub fn is_3d(p: &Pose) -> bool {
    p.yaw != 0.0 || p.pitch != 0.0
}

/// Layer-local px (0..size) -> canvas px, with yaw/pitch seen in perspective
/// (kit.py card_quad: scale, then yaw, pitch and roll about the anchor, then
/// x,y *= f / (f + z) around the anchor's canvas position).
pub fn local_to_canvas_3d(p: &Pose, size: Vec2, focal: f32) -> Homog {
    let (sy, cy) = p.yaw.to_radians().sin_cos();
    let (sp, cp) = p.pitch.to_radians().sin_cos();
    let f = focal.max(1.0);
    // rows of Rx(pitch) Ry(yaw) applied to (x, y, 0); z' = row 3 feeds w = 1 + z'/f
    let proj = Homog([cy, 0.0, 0.0, sp * sy, cp, 0.0, -cp * sy / f, sp / f, 1.0]);
    let pre = Affine::scale(p.scale * p.scale_xy[0], p.scale * p.scale_xy[1]).then_after(&Affine::translate(-p.anchor[0] * size[0], -p.anchor[1] * size[1]));
    let post = Affine::translate(p.position[0], p.position[1]).then_after(&Affine::rotate(p.rotation));
    Homog::from_affine(&post).then_after(&proj).then_after(&Homog::from_affine(&pre))
}

/// The layer's outline in canvas px (tl, tr, br, bl), 3D turn included.
pub fn layer_quad(p: &Pose, size: Vec2, focal: f32) -> [Vec2; 4] {
    let c = [[0.0, 0.0], [size[0], 0.0], [size[0], size[1]], [0.0, size[1]]];
    if is_3d(p) {
        let h = local_to_canvas_3d(p, size, focal);
        c.map(|q| h.apply(q).unwrap_or([p.position[0], p.position[1]]))
    } else {
        let m = local_to_canvas(p, size);
        c.map(|q| m.apply(q))
    }
}

/// Canvas px -> what the camera sees, in canvas px (kit.py camera(): zoom about
/// a focus point, clamped so the frame never leaves the canvas).
pub fn camera(scene: &Scene, t: f32) -> Affine {
    let sc = crate::expr::Scope { scene_dur: scene.duration, dur: scene.duration, fps: scene.fps, ..crate::expr::scope() };
    crate::component::with_scene_params(scene, t, || crate::expr::with_scope(sc, || camera_raw(scene, t)))
}

fn camera_raw(scene: &Scene, t: f32) -> Affine {
    let (w, h) = (scene.width as f32, scene.height as f32);
    let z = scene.camera.zoom.eval(t).max(0.01);
    let f = scene.camera.focus.as_ref().map_or([w / 2.0, h / 2.0], |tr| tr.eval(t));
    let (cw, ch) = (w / z, h / z);
    let x0 = if z >= 1.0 { (f[0] - cw / 2.0).clamp(0.0, w - cw) } else { f[0] - cw / 2.0 };
    let y0 = if z >= 1.0 { (f[1] - ch / 2.0).clamp(0.0, h - ch) } else { f[1] - ch / 2.0 };
    let mut sh = [0.0, 0.0];
    for s in &scene.camera.shake {
        let o = s.offset(t);
        sh[0] += o[0];
        sh[1] += o[1];
    }
    Affine::scale(z, z).then_after(&Affine::translate(-x0 - sh[0], -y0 - sh[1]))
}

pub struct ShadowDraw {
    /// Offset in output px.
    pub offset: Vec2,
    /// 0..1
    pub color: [f32; 3],
    pub alpha: f32,
}

pub struct DrawItem {
    pub layer: usize,
    pub key: String,
    pub tex: Arc<Tex>,
    /// Texture px -> output px.
    pub m: Affine,
    /// Output px -> texture px.
    pub inv: Affine,
    pub opacity: f32,
    /// Mip level to sample (fractional = blend two levels).
    pub lod: f32,
    pub shadow: Option<ShadowDraw>,
    /// Glow halo (offset is zero), drawn after the shadow, before the layer.
    pub glow: Option<ShadowDraw>,
    pub blend: crate::shape::Blend,
    /// Layer color grade at this time (see scene::Grade::at).
    pub grade: Option<[f32; 7]>,
    /// Set for layers turned in 3D: texture px -> output px and back, used
    /// instead of `m`/`inv` (which then hold the flat pose).
    pub h: Option<(Homog, Homog)>,
    /// rgb *= 1 - shade (a 3D-turned card darkening edge-on).
    pub shade: f32,
    /// A nested scene's frame. When `tex` has no pixels (no levels) the
    /// backend renders this plan first and draws the result as the texture.
    pub comp: Option<Arc<FramePlan>>,
    /// Extend the picture past its content rect (clamp or mirror) over the whole output.
    pub edge: Option<EdgeDraw>,
    /// Sample the nearest texel (layer `sampling: nearest`).
    pub nearest: bool,
}

impl DrawItem {
    /// Output px -> texture px.
    pub fn out_to_tex(&self, p: Vec2) -> Option<Vec2> {
        match &self.h {
            Some((_, hi)) => hi.apply(p),
            None => Some(self.inv.apply(p)),
        }
    }
    /// The texture's corners in output px (tl, tr, br, bl).
    pub fn corners(&self) -> Option<[Vec2; 4]> {
        let (w, h) = (self.tex.w as f32, self.tex.h as f32);
        let c = [[0.0, 0.0], [w, 0.0], [w, h], [0.0, h]];
        match &self.h {
            Some((hm, _)) => Some([hm.apply(c[0])?, hm.apply(c[1])?, hm.apply(c[2])?, hm.apply(c[3])?]),
            None => Some(c.map(|q| self.m.apply(q))),
        }
    }
}

/// How a layer continues past its content: `rect` is x0, y0, x1, y1 in texture px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EdgeDraw {
    pub mode: Edge,
    pub rect: [f32; 4],
}

impl EdgeDraw {
    /// Texture px -> the texture px actually sampled (same maths as fold() in gpu.wgsl).
    #[inline]
    pub fn fold(&self, p: Vec2) -> Vec2 {
        [fold1(p[0], self.rect[0], self.rect[2], self.mode), fold1(p[1], self.rect[1], self.rect[3], self.mode)]
    }
}

#[inline]
fn fold1(p: f32, lo: f32, hi: f32, mode: Edge) -> f32 {
    let mut q = p;
    if mode == Edge::Reflect {
        let w = hi - lo;
        let mut r = (p - lo) - 2.0 * w * ((p - lo) / (2.0 * w)).floor();
        if r > w {
            r = 2.0 * w - r;
        }
        q = lo + r;
    }
    q.clamp(lo + 0.5, (hi - 0.5).max(lo + 0.5))
}

pub struct FramePlan {
    pub width: u32,
    pub height: u32,
    /// Output px per canvas px (0.5 for half-size previews).
    pub res: f32,
    /// Premultiplied 0..1
    pub background: [f32; 4],
    pub items: Vec<DrawItem>,
    pub grain: f32,
    pub grain_frame: u32,
    pub vignette: f32,
}

/// Output px -> texture px, and the mip level for it.
pub fn lod_for(inv: &Affine) -> f32 {
    let dx = (inv.a * inv.a + inv.d * inv.d).sqrt();
    let dy = (inv.b * inv.b + inv.e * inv.e).sqrt();
    dx.max(dy).max(1e-6).log2().max(0.0)
}

/// Draw order at time t: indices into scene.layers, back to front.
pub fn draw_order(scene: &Scene, t: f32) -> Vec<usize> {
    let mut v: Vec<(f32, u32, usize)> = scene.layers.iter().enumerate().map(|(i, l)| (l.transform.z.eval(t), scene.track_of(i), i)).collect();
    v.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    v.into_iter().map(|x| x.2).collect()
}

/// Build the draw list for time t at `res` output px per canvas px.
/// Layers whose textures fail to load are skipped and reported in `errors`.
pub fn build(scene: &Scene, assets: &mut Assets, t: f32, res: f32, errors: &mut Vec<String>) -> FramePlan {
    build_opts(scene, assets, t, res, true, errors)
}

/// As `build`, optionally ignoring the scene camera (the editor's "camera off" view).
pub fn build_opts(scene: &Scene, assets: &mut Assets, t: f32, res: f32, use_camera: bool, errors: &mut Vec<String>) -> FramePlan {
    build_nested(scene, assets, t, res, use_camera, errors, &mut vec![])
}

/// `stack`: the comp scenes we're inside (to refuse a scene that includes itself).
pub(crate) fn build_nested(scene: &Scene, assets: &mut Assets, t: f32, res: f32, use_camera: bool, errors: &mut Vec<String>, stack: &mut Vec<PathBuf>) -> FramePlan {
    build_inner(scene, assets, t, res, use_camera, &Affine::IDENTITY, errors, stack)
}

/// The expression scope of copy i (of n) of a layer.
pub fn layer_scope(scene: &Scene, layer: &Layer, i: usize, n: usize) -> crate::expr::Scope {
    crate::expr::Scope {
        layer_in: layer.t_in,
        dur: layer.end(scene.duration) - layer.t_in,
        scene_dur: scene.duration,
        fps: scene.fps,
        i: i as f32,
        n: n as f32,
        u: 0.0,
        copy: i as f32,
    }
}

/// The canvas frame a layer's position lives in, from its `parent` chain
/// (each parent: translate to its position, turn, scale), and the parents'
/// opacity multiplied. Identity and 1 without a parent.
pub fn parent_frame(scene: &Scene, layer: &Layer, t: f32) -> (Affine, f32) {
    let mut chain = vec![];
    let mut cur = layer.parent.as_deref();
    while let Some(id) = cur {
        let Some(p) = scene.layer(id) else { break };
        if chain.len() > 32 || p.id == layer.id || chain.iter().any(|c: &&Layer| c.id == p.id) {
            break;
        }
        chain.push(p);
        cur = p.parent.as_deref();
    }
    let mut m = Affine::IDENTITY;
    let mut op = 1.0;
    for p in chain.iter().rev() {
        let pp = pose_in(scene, p, t);
        m = m
            .then_after(&Affine::translate(pp.position[0], pp.position[1]))
            .then_after(&Affine::rotate(pp.rotation))
            .then_after(&Affine::scale(pp.scale * pp.scale_xy[0], pp.scale * pp.scale_xy[1]));
        // a group's children live in its own px, from its top-left
        if let Some(o) = group_origin(scene, p, &pp) {
            m = m.then_after(&Affine::translate(-o[0], -o[1]));
        }
        op *= pp.opacity;
    }
    (m, op)
}

/// For a group whose children are in its own px: where its anchor point is in
/// them (the children's frame is shifted back by this from the anchor).
fn group_origin(scene: &Scene, layer: &Layer, p: &Pose) -> Option<Vec2> {
    match &layer.kind {
        LayerKind::Group(g) if g.corner_origin(scene.version) => Some([p.anchor[0] * g.size[0].max(1.0), p.anchor[1] * g.size[1].max(1.0)]),
        _ => None,
    }
}

/// Layer px -> canvas px including parents (what the stage outline uses).
pub fn layer_to_canvas(scene: &Scene, layer: &Layer, p: &Pose, size: Vec2, t: f32) -> Affine {
    parent_frame(scene, layer, t).0.then_after(&local_to_canvas(p, size))
}

/// Is the layer drawn inside a `unit` group (not on its own)?
pub fn in_unit_group(scene: &Scene, layer: &Layer) -> bool {
    let mut cur = layer.parent.as_deref();
    let mut n = 0;
    while let Some(id) = cur {
        let Some(p) = scene.layer(id) else { return false };
        if is_unit_group(p) {
            return true;
        }
        n += 1;
        if n > 32 {
            return false;
        }
        cur = p.parent.as_deref();
    }
    false
}

/// Does the layer's picture go through the effect stack?
/// A group drawn as one picture: `unit`, or with effects, masks or a matte
/// (they clip and process everything inside it).
pub fn is_unit_group(layer: &Layer) -> bool {
    matches!(&layer.kind, LayerKind::Group(g) if g.unit) || (matches!(layer.kind, LayerKind::Group(_)) && needs_fx(layer))
}

pub fn needs_fx(layer: &Layer) -> bool {
    layer.effects.iter().any(|e| e.enabled) || !layer.mask.is_empty() || layer.matte.is_some()
}

/// Ids of layers used as hidden track mattes.
fn hidden_mattes(scene: &Scene) -> std::collections::HashSet<&str> {
    scene.layers.iter().filter_map(|l| l.matte.as_ref().filter(|m| !m.show).map(|m| m.layer.as_str())).collect()
}

struct Ctx<'a> {
    scene: &'a Scene,
    view: Affine,
    stack: &'a mut Vec<PathBuf>,
    errors: &'a mut Vec<String>,
    /// Matte lookups in progress (cycle guard).
    mattes: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
fn build_inner(scene: &Scene, assets: &mut Assets, t: f32, res: f32, use_camera: bool, pre: &Affine, errors: &mut Vec<String>, stack: &mut Vec<PathBuf>) -> FramePlan {
    // every expression in a component (camera, layers, effects, post) reads its params
    crate::component::with_scene_params(scene, t, || build_params(scene, assets, t, res, use_camera, pre, errors, stack))
}

#[allow(clippy::too_many_arguments)]
fn build_params(scene: &Scene, assets: &mut Assets, t: f32, res: f32, use_camera: bool, pre: &Affine, errors: &mut Vec<String>, stack: &mut Vec<PathBuf>) -> FramePlan {
    let ow = ((scene.width as f32 * res).round() as u32).max(1);
    let oh = ((scene.height as f32 * res).round() as u32).max(1);
    let cam = if use_camera { camera(scene, t) } else { Affine::IDENTITY };
    let view = Affine::scale(res, res).then_after(&cam).then_after(pre);
    let bg = scene.background;
    let ba = bg[3] as f32 / 255.0;
    let background = [bg[0] as f32 / 255.0 * ba, bg[1] as f32 / 255.0 * ba, bg[2] as f32 / 255.0 * ba, ba];
    let base_scope = crate::expr::Scope { scene_dur: scene.duration, fps: scene.fps, ..Default::default() };
    let mut items: Vec<DrawItem> = vec![];
    crate::expr::with_scope(base_scope, || {
        let hidden = hidden_mattes(scene);
        let mut cx = Ctx { scene, view, stack, errors, mattes: vec![] };
        for i in draw_order(scene, t) {
            let layer = &scene.layers[i];
            if hidden.contains(layer.id.as_str()) || in_unit_group(scene, layer) {
                continue;
            }
            match &layer.kind {
                LayerKind::Adjustment(_) => {
                    if layer.visible_at(t) {
                        let p = crate::expr::with_scope(layer_scope(scene, layer, 0, 1), || pose(layer, t));
                        let (_, pop) = parent_frame(scene, layer, t);
                        let mut fx: Vec<crate::fx::EffectAt> = crate::expr::with_scope(layer_scope(scene, layer, 0, 1), || layer.effects.iter().filter_map(|e| e.at(t, res)).collect());
                        if assets.preview() {
                            // playback: an adjustment that changes nothing (a beat flash between beats)
                            // isn't worth re-rendering the whole frame on the CPU every frame
                            fx.retain(|e| !e.is_noop());
                        }
                        let masks: Vec<crate::fx::MaskAt> = crate::expr::with_scope(layer_scope(scene, layer, 0, 1), || layer.mask.iter().map(|m| m.at(t, res)).collect());
                        let opacity = p.opacity * pop;
                        if opacity > 0.0 && (!fx.is_empty() || !masks.is_empty()) {
                            match whole_frame(assets, &mut items, &fx, &masks, t, res, ow, oh, background, &format!("adj|{}", layer.id)) {
                                Ok(it) => {
                                    let it = DrawItem { layer: i, opacity, blend: layer.blend, grade: layer.grade.as_ref().and_then(|g| g.at(t)), ..it };
                                    // a track matte limits where the adjusted copy shows (text-shaped inverts)
                                    let it = if layer.matte.is_some() {
                                        let mut only_matte = layer.clone();
                                        only_matte.effects.clear();
                                        only_matte.mask = Default::default();
                                        fx_item(&mut cx, assets, &only_matte, it, t, 1.0)
                                    } else {
                                        Some(it)
                                    };
                                    items.extend(it);
                                }
                                Err(e) => cx.errors.push(format!("layer \"{}\": {e:#}", layer.id)),
                            }
                        }
                    }
                    continue;
                }
                LayerKind::Group(_) if !is_unit_group(layer) => continue,
                // sound only: mixed, never drawn
                LayerKind::Audio(_) => continue,
                _ => {}
            }
            let n = layer.repeat.as_ref().map_or(1, |r| crate::expr::with_scope(layer_scope(scene, layer, 0, 1), || r.count_at(t)));
            let copies: Vec<usize> = if layer.repeat.as_ref().map_or(false, |r| r.reverse) { (0..n).rev().collect() } else { (0..n).collect() };
            for c in copies {
                crate::expr::with_scope(layer_scope(scene, layer, c, n), || {
                    let off = layer.repeat.as_ref().map(|r| r.copy(c, t));
                    if let Some(it) = layer_item(&mut cx, assets, i, t, off) {
                        items.push(it);
                    }
                });
            }
        }
        // scene `post` effects over the finished frame
        if !scene.post.is_empty() {
            let mut fx: Vec<crate::fx::EffectAt> = scene.post.iter().filter_map(|e| e.at(t, res)).collect();
            if assets.preview() {
                fx.retain(|e| !e.is_noop());
            }
            if !fx.is_empty() {
                match whole_frame(assets, &mut items, &fx, &[], t, res, ow, oh, background, "post") {
                    Ok(it) => items.push(it),
                    Err(e) => cx.errors.push(format!("post effects: {e:#}")),
                }
            }
        }
    });
    let fx = &scene.effects;
    FramePlan {
        width: ow,
        height: oh,
        res,
        background,
        items,
        grain: fx.grain,
        grain_frame: ((t * fx.grain_fps.max(0.01)).floor().max(0.0) as u32) % 6,
        vignette: fx.vignette,
    }
}

/// Render what's drawn so far (on the CPU), run effects and masks over it and
/// return it as one full-frame item (adjustment layers and scene `post`).
#[allow(clippy::too_many_arguments)]
fn whole_frame(assets: &mut Assets, items: &mut Vec<DrawItem>, fx: &[crate::fx::EffectAt], masks: &[crate::fx::MaskAt], t: f32, res: f32, ow: u32, oh: u32, background: [f32; 4], tag: &str) -> Result<DrawItem> {
    let sub = FramePlan { width: ow, height: oh, res, background, items: std::mem::take(items), grain: 0.0, grain_frame: 0, vignette: 0.0 };
    let mut h = std::collections::hash_map::DefaultHasher::new();
    {
        use std::hash::{Hash, Hasher};
        crate::comp::plan_hash(&sub).hash(&mut h);
        for e in fx {
            e.key().hash(&mut h);
        }
        format!("{masks:?}").hash(&mut h);
        let _ = h.finish();
    }
    let key = format!("{tag}|{ow}x{oh}|{:016x}", std::hash::Hasher::finish(&h));
    let partial = assets.loading > 0;
    crate::fx::SHADER_ROOT.with(|r| *r.borrow_mut() = assets.root.clone());
    let built = assets.cached_or_build(&key, |_| {
        let img = crate::cpu::render(&sub);
        let size = [ow as f32, oh as f32];
        let im = crate::fx::Img::from_straight(&img, [0.0, 0.0], size);
        let cx = crate::fx::FxCtx { t, default_edge: crate::fx::EdgeMode::Clamp, px: res };
        let out = crate::fx::process_frame(im, fx, masks, &cx);
        Ok(crate::raster::make_tex(&out.to_straight(), [0.0, 0.0], size, None))
    });
    *items = sub.items;
    if partial {
        assets.forget(&key);
    }
    if let Some(e) = crate::fx::SHADER_ERR.with(|x| x.borrow_mut().take()) {
        anyhow::bail!("{e}");
    }
    let tex = built?;
    Ok(DrawItem {
        layer: usize::MAX,
        key,
        tex,
        m: Affine::IDENTITY,
        inv: Affine::IDENTITY,
        opacity: 1.0,
        lod: 0.0,
        shadow: None,
        glow: None,
        blend: crate::shape::Blend::Normal,
        grade: None,
        h: None,
        shade: 0.0,
        comp: None,
        edge: None,
        nearest: false,
    })
}

/// How big a photo gets: output px per photo px at the largest of its scale keys (so popping
/// in from nothing doesn't rebuild it at every size). None when it isn't a photo.
fn still_size(layer: &Layer, p: &Pose, lview: &Affine) -> Option<f32> {
    if !matches!(layer.kind, LayerKind::Image(_)) {
        return None;
    }
    let peak = layer.transform.scale.keys.iter().fold(p.scale.abs(), |m, k| m.max(k.v.abs()));
    let big = Pose { scale: peak, ..p.clone() };
    let s = lview.then_after(&local_to_canvas(&big, [1.0, 1.0])).det().abs().sqrt();
    // in 3D the near side is bigger than that
    (s.is_finite() && !is_3d(p)).then_some(s)
}

/// `still_size` for a layer at t on a stage at scale `res`, before it's drawn.
pub(crate) fn still_shown(scene: &Scene, layer: &Layer, t: f32, res: f32) -> Option<f32> {
    if !matches!(layer.kind, LayerKind::Image(_)) {
        return None;
    }
    crate::expr::with_scope(layer_scope(scene, layer, 0, 1), || {
        let p = pose_in(scene, layer, t);
        let view = Affine::scale(res, res).then_after(&camera(scene, t));
        still_size(layer, &p, &view.then_after(&parent_frame(scene, layer, t).0))
    })
}

/// One layer (one repeater copy) as a draw item: pose, parents, texture,
/// effects, masks and matte. Call inside the copy's expression scope.
fn layer_item(cx: &mut Ctx, assets: &mut Assets, i: usize, t: f32, off: Option<crate::fx::CopyOffset>) -> Option<DrawItem> {
    let scene = cx.scene;
    let layer = &scene.layers[i];
    let tt = t + off.map_or(0.0, |o| o.time);
    if !layer.visible_at(tt) {
        return None;
    }
    let mut p = pose_in(scene, layer, tt);
    if let Some(o) = off {
        p.position = [p.position[0] + o.position[0], p.position[1] + o.position[1]];
        p.rotation += o.rotation;
        p.scale *= o.scale;
        p.opacity = (p.opacity * o.opacity).clamp(0.0, 1.0);
    }
    let (pf, pop) = parent_frame(scene, layer, tt);
    p.opacity *= pop;
    if p.opacity <= 0.0 || p.scale.abs() < 1e-5 || p.scale_xy[0].abs() < 1e-5 || p.scale_xy[1].abs() < 1e-5 {
        return None;
    }
    let lview = cx.view.then_after(&pf);
    let mut kt = 1.0;
    let base = match &layer.kind {
        LayerKind::Comp(spec) => match crate::comp::item(layer, spec, i, &p, &lview, [scene.width, scene.height], assets, tt, cx.errors, cx.stack) {
            Ok(Some(mut it)) => {
                // comps are rendered at the size they're shown: texture px per layer px
                kt = (it.tex.w as f32 - 2.0 * it.tex.origin[0]) / it.tex.size[0].max(1e-3);
                it.nearest = layer.sampling == crate::fx::Sampling::Nearest;
                it
            }
            Ok(None) => return None,
            Err(e) => {
                cx.errors.push(format!("layer \"{}\": {e:#}", layer.id));
                return None;
            }
        },
        _ => {
            // captions pick their texture from the words; the line fades and rises as it comes in
            let mut cap = (1.0f32, 0.0f32);
            let got = match &layer.kind {
                LayerKind::Captions(c) => crate::captions::layer_tex(scene, assets, layer, c, tt).map(|o| {
                    o.map(|(k, tex, fade, dy)| {
                        cap = (fade, dy);
                        (k, tex)
                    })
                }),
                LayerKind::Group(g) => {
                    // drawn at the size it's shown (1/8 steps): crisp when big, the sticker's rim and noise in proportion when small
                    let shown = lview.then_after(&local_to_canvas(&p, [1.0, 1.0])).det().abs().sqrt();
                    kt = if shown.is_finite() { ((shown * 8.0).ceil() / 8.0).clamp(0.125, 6.0) } else { 1.0 };
                    group_tex(cx, assets, layer, g, tt, kt).map(Some)
                }
                LayerKind::Baked(_) if assets.background && crate::assets::playback() => {
                    // editor playback: video decodes at (about) the size it's shown; the
                    // texture says what it got (a proxy can be smaller than asked)
                    let shown = lview.then_after(&local_to_canvas(&p, [1.0, 1.0])).det().abs().sqrt();
                    let r = crate::assets::with_raster_k(crate::assets::video_scale_step(shown), || assets.layer_tex(layer, tt));
                    if let Ok(Some((_, tex))) = &r {
                        kt = (tex.w as f32 - 2.0 * tex.origin[0]) / tex.size[0].max(1e-3);
                    }
                    r
                }
                _ => {
                    // shown bigger than 1:1? text and stickers are rebuilt at that size
                    let shown = lview.then_after(&local_to_canvas(&p, [1.0, 1.0])).det().abs().sqrt();
                    kt = crate::assets::raster_bucket(layer, shown);
                    if kt == 1.0 && shown < 1.0 && matches!(layer.kind, LayerKind::Text(_)) && assets.preview() && !assets.has_full_tex(layer, tt) {
                        // playback, shown smaller than 1:1: text that's rebuilt as it plays (typing,
                        // counters) is laid out at the size it's shown, unless the full one is at hand
                        kt = ((shown * 8.0).ceil() / 8.0).clamp(0.25, 1.0);
                    }
                    let photo = if (assets.background || assets.small) && kt == 1.0 { still_size(layer, &p, &lview).map(|s| assets.still_k(layer, s)) } else { None };
                    kt = photo.unwrap_or(kt);
                    // highlighter marks are sized for the scale the image is shown at (camera aside)
                    let marks = match &layer.kind {
                        LayerKind::Image(im) if !im.marks.is_empty() => Some(crate::marks::shown_for(layer, p.scale, off.map_or(1.0, |o| o.scale), p.scale_xy, pf.det())),
                        _ => None,
                    };
                    let r = crate::marks::with_shown_scale(marks, || crate::assets::with_raster_k(kt, || assets.layer_tex(layer, tt)));
                    if photo.is_some() {
                        // it may still be showing the picture made for another size
                        if let Ok(Some((key, _))) = &r {
                            kt = crate::assets::key_scale(key);
                        }
                    }
                    if matches!(layer.kind, LayerKind::Baked(_)) && assets.background {
                        // a preview frame still on screen from playback is smaller than asked
                        if let Ok(Some((_, tex))) = &r {
                            kt = (tex.w as f32 - 2.0 * tex.origin[0]) / tex.size[0].max(1e-3);
                        }
                    }
                    r
                }
            };
            let (key, tex) = match got {
                Ok(Some(x)) => x,
                Ok(None) => return None, // still loading (counted in assets.loading)
                Err(e) => {
                    cx.errors.push(format!("{e:#}"));
                    return None;
                }
            };
            make_item(layer, i, key, tex, &p, &lview, &cx.view, cap, tt, kt)?
        }
    };
    if !needs_fx(layer) {
        return Some(base);
    }
    fx_item(cx, assets, layer, base, tt, kt)
}

/// The draw item for a texture at a pose (`lview` includes the parents; the
/// shadow offset lives on screen, so it uses `view`).
#[allow(clippy::too_many_arguments)]
fn make_item(layer: &Layer, i: usize, key: String, tex: Arc<Tex>, p: &Pose, lview: &Affine, view: &Affine, cap: (f32, f32), t: f32, k: f32) -> Option<DrawItem> {
    // texture px -> layer px (k texture px per layer px when rebuilt at the shown size)
    let pre = if k == 1.0 { Affine::translate(-tex.origin[0], -tex.origin[1] + cap.1) } else { Affine::scale(1.0 / k, 1.0 / k).then_after(&Affine::translate(-tex.origin[0], -tex.origin[1] + cap.1 * k)) };
    let m = lview.then_after(&local_to_canvas(p, tex.size)).then_after(&pre);
    let inv = m.invert()?;
    let (h, shade) = turn(layer, p, lview, tex.size, &pre, tex.w as f32, tex.h as f32)?;
    let edge = edge_of(layer, &tex, k);
    let shadow = layer.shadow.as_ref().filter(|_| tex.shadow.is_some() && edge.is_none()).map(|s| {
        // shadow offsets live on screen; the camera zoom scales them like the rest of the frame
        let off = view.apply_vec([s.dx.eval(t), s.dy.eval(t)]);
        ShadowDraw { offset: off, color: [s.color[0] as f32 / 255.0, s.color[1] as f32 / 255.0, s.color[2] as f32 / 255.0], alpha: s.alpha.eval(t).max(0.0) }
    });
    let glow = layer.glow.as_ref().filter(|_| tex.glow.is_some() && edge.is_none()).map(|g| ShadowDraw { offset: [0.0, 0.0], color: g.color.map(|c| c as f32 / 255.0), alpha: g.alpha.eval(t).max(0.0) }).filter(|g| g.alpha > 0.0);
    let grade = if layer.grade_before_sticker { None } else { layer.grade.as_ref().and_then(|g| g.at(t)) };
    Some(DrawItem {
        layer: i,
        key,
        lod: lod_for(&inv),
        tex,
        m,
        inv,
        opacity: p.opacity * cap.0,
        shadow,
        glow,
        blend: layer.blend,
        grade,
        h,
        shade,
        comp: None,
        edge,
        nearest: layer.sampling == crate::fx::Sampling::Nearest,
    })
}

/// A `unit` group's picture: its children drawn together (CPU) at layer px
/// (v1 files: the group's anchor point at their origin), then its sticker/shadow/glow.
fn group_tex(cx: &mut Ctx, assets: &mut Assets, layer: &Layer, g: &crate::fx::GroupSpec, t: f32, k: f32) -> Result<(String, Arc<Tex>)> {
    let scene = cx.scene;
    // the group's descendants, in scene order; its direct children lose the parent link
    let mut ids: Vec<&str> = vec![layer.id.as_str()];
    let mut layers = vec![];
    for _ in 0..32 {
        let before = layers.len();
        for l in &scene.layers {
            if l.parent.as_deref().map_or(false, |p| ids.contains(&p)) && !ids.contains(&l.id.as_str()) {
                ids.push(l.id.as_str());
                layers.push(l);
            }
        }
        if layers.len() == before {
            break;
        }
    }
    let mut sub_layers: Vec<Layer> = scene.layers.iter().filter(|l| layers.iter().any(|c| c.id == l.id)).cloned().collect();
    for l in &mut sub_layers {
        if l.parent.as_deref() == Some(layer.id.as_str()) {
            l.parent = None;
        }
    }
    let (w, h) = (g.size[0].max(1.0), g.size[1].max(1.0));
    let sub = Scene {
        width: w.ceil() as u32,
        height: h.ceil() as u32,
        background: [0, 0, 0, 0],
        layers: sub_layers,
        effects: Default::default(),
        camera: Default::default(),
        post: vec![],
        ..scene.clone_shallow()
    };
    // children in the group's px already sit in the picture; anchor-measured ones move by the anchor
    let pre = if g.corner_origin(scene.version) {
        Affine::IDENTITY
    } else {
        let anchor = layer.transform.anchor.eval(t);
        Affine::translate(anchor[0] * w, anchor[1] * h)
    };
    let mut errs = vec![];
    // k picture px per group px
    let plan = build_inner(&sub, assets, t, k, false, &pre, &mut errs, cx.stack);
    for e in errs {
        cx.errors.push(format!("in group \"{}\": {e}", layer.id));
    }
    let key = format!("group|{}|{:016x}|{}|x{k}", layer.id, crate::comp::plan_hash(&plan), assets.key_style(layer, t)?);
    let tex = assets.cached_or_build(&key, |_| {
        let img = crate::cpu::render(&plan);
        Ok(crate::assets::with_raster_k(k, || Assets::with_prescaled(|| Assets::finish_t(layer, img, [0.0, 0.0], [w * k, h * k], t))))
    })?;
    Ok((key, tex))
}

/// Run the layer's effects, masks and matte over its texture and return the
/// item drawing the result (same placement, the texture grown by the padding).
fn fx_item(cx: &mut Ctx, assets: &mut Assets, layer: &Layer, base: DrawItem, t: f32, kt: f32) -> Option<DrawItem> {
    if base.tex.levels.is_empty() {
        return Some(base);
    }
    let mut fxs: Vec<crate::fx::EffectAt> = layer.effects.iter().filter_map(|e| e.at(t, kt)).collect();
    let masks: Vec<crate::fx::MaskAt> = layer.mask.iter().map(|m| m.at(t, kt)).collect();
    if assets.preview() {
        fxs.retain(|e| !e.is_noop());
        if fxs.is_empty() && masks.is_empty() && layer.matte.is_none() {
            return Some(base);
        }
    }
    let mut matte = None;
    if let Some(mt) = &layer.matte {
        use crate::fx::MatteMode;
        let inverted = matches!(mt.mode, MatteMode::AlphaInverted | MatteMode::LumaInverted);
        let found = cx.scene.layers.iter().position(|l| l.id == mt.layer);
        let mi = match found {
            Some(j) if !cx.mattes.contains(&mt.layer) && j != base.layer => {
                cx.mattes.push(layer.id.clone());
                let ml = &cx.scene.layers[j];
                let it = crate::expr::with_scope(layer_scope(cx.scene, ml, 0, 1), || layer_item(cx, assets, j, t, None));
                cx.mattes.pop();
                it
            }
            Some(_) => {
                cx.errors.push(format!("layer \"{}\": matte cycle through \"{}\"", layer.id, mt.layer));
                None
            }
            None => {
                cx.errors.push(format!("layer \"{}\": matte layer \"{}\" not found", layer.id, mt.layer));
                None
            }
        };
        match mi {
            Some(m) if !m.tex.levels.is_empty() => {
                let a_to_out = match &base.h {
                    Some((h, _)) => *h,
                    None => Homog::from_affine(&base.m),
                };
                let out_to_m = match &m.h {
                    Some((_, hi)) => *hi,
                    None => Homog::from_affine(&m.inv),
                };
                matte = Some(crate::fx::MatteSample { map: out_to_m.then_after(&a_to_out), key: m.key.clone(), level: m.tex.clone(), mode: mt.mode, opacity: m.opacity });
            }
            // nothing to show through: an alpha matte hides the layer, an inverted one leaves it
            _ if !inverted => return None,
            _ => {}
        }
    }
    let size = [base.tex.size[0] * kt, base.tex.size[1] * kt];
    let key = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for e in &fxs {
            e.key().hash(&mut h);
        }
        format!("{masks:?}").hash(&mut h);
        if let Some(m) = &matte {
            m.key.hash(&mut h);
            m.map.0.iter().for_each(|v| ((v * 1e4).round() as i64).hash(&mut h));
            (m.mode as u8, (m.opacity * 1e4) as i32).hash(&mut h);
        }
        format!("{}|fx{:016x}", base.key, h.finish())
    };
    let sh = Assets::shadow_sigma(layer).map(|s| s * kt);
    let gl = Assets::glow_sigma(layer).map(|s| s * kt);
    let btex = base.tex.clone();
    crate::fx::SHADER_ROOT.with(|r| *r.borrow_mut() = assets.root.clone());
    let built = assets.cached_or_build(&key, |_| {
        let img = crate::fx::Img::from_level(&btex.levels[0], btex.origin, size);
        let fcx = crate::fx::FxCtx { t, default_edge: crate::fx::EdgeMode::Transparent, px: kt };
        let out = crate::fx::process(img, &fxs, &masks, matte.as_ref(), &fcx);
        let mut tex = crate::raster::make_tex_glow(&out.to_straight(), out.origin, size, sh, gl);
        tex.size = btex.size;
        Ok(tex)
    });
    if let Some(e) = crate::fx::SHADER_ERR.with(|x| x.borrow_mut().take()) {
        cx.errors.push(format!("layer \"{}\": {e}", layer.id));
    }
    let tex = match built {
        Ok(t) => t,
        Err(e) => {
            cx.errors.push(format!("layer \"{}\": {e:#}", layer.id));
            return Some(base);
        }
    };
    // the texture grew by `pad` px on each side: shift the maps to match
    let pad = [tex.origin[0] - btex.origin[0], tex.origin[1] - btex.origin[1]];
    let sh = Affine::translate(-pad[0], -pad[1]);
    let m = base.m.then_after(&sh);
    let inv = Affine::translate(pad[0], pad[1]).then_after(&base.inv);
    let h = base.h.map(|(h, hi)| (h.then_after(&Homog::from_affine(&sh)), Homog::from_affine(&Affine::translate(pad[0], pad[1])).then_after(&hi)));
    let edge = base.edge.map(|e| EdgeDraw { rect: [e.rect[0] + pad[0], e.rect[1] + pad[1], e.rect[2] + pad[0], e.rect[3] + pad[1]], ..e });
    let shadow = base.shadow.filter(|_| tex.shadow.is_some());
    let glow = base.glow.filter(|_| tex.glow.is_some());
    Some(DrawItem { key, tex, m, inv, h, edge, shadow, glow, comp: None, ..base })
}

/// A layer turned in 3D: its homography (texture px -> output px, and back)
/// and edge shade; `pre` maps texture px to layer px. (None, 0) when flat;
/// None when it can't be drawn (edge-on, or a corner behind the eye).
#[allow(clippy::type_complexity)]
pub(crate) fn turn(layer: &Layer, p: &Pose, view: &Affine, size: Vec2, pre: &Affine, tw: f32, th: f32) -> Option<(Option<(Homog, Homog)>, f32)> {
    if !is_3d(p) {
        return Some((None, 0.0));
    }
    let hm = Homog::from_affine(view).then_after(&local_to_canvas_3d(p, size, layer.perspective)).then_after(&Homog::from_affine(pre));
    let hi = hm.invert()?;
    if [[0.0, 0.0], [tw, 0.0], [tw, th], [0.0, th]].iter().any(|&c| hm.apply3(c)[2] <= 1e-3) {
        return None;
    }
    Some((Some((hm, hi)), (layer.edge_shade * p.yaw.to_radians().sin().abs()).clamp(0.0, 1.0)))
}

/// The layer's edge mode over its content rect (`k` texture px per layer px).
pub(crate) fn edge_of(layer: &Layer, tex: &Tex, k: f32) -> Option<EdgeDraw> {
    let mode = match &layer.kind {
        LayerKind::Baked(b) => b.edge,
        LayerKind::Comp(c) => c.edge,
        _ => Edge::Transparent,
    };
    (mode != Edge::Transparent).then(|| EdgeDraw { mode, rect: [tex.origin[0], tex.origin[1], tex.origin[0] + tex.size[0] * k, tex.origin[1] + tex.size[1] * k] })
}

/// Things a backend turns a plan into.
pub trait Backend {
    fn name(&self) -> &'static str;
    /// RGBA8, straight alpha (opaque when the background is).
    fn render(&mut self, plan: &FramePlan) -> Result<image::RgbaImage>;
}
