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
    let ow = ((scene.width as f32 * res).round() as u32).max(1);
    let oh = ((scene.height as f32 * res).round() as u32).max(1);
    let cam = if use_camera { camera(scene, t) } else { Affine::IDENTITY };
    let view = Affine::scale(res, res).then_after(&cam);
    let bg = scene.background;
    let ba = bg[3] as f32 / 255.0;
    let mut items = vec![];
    for i in draw_order(scene, t) {
        let layer = &scene.layers[i];
        if !layer.visible_at(t) {
            continue;
        }
        let p = pose(layer, t);
        if p.opacity <= 0.0 || p.scale.abs() < 1e-5 || p.scale_xy[0].abs() < 1e-5 || p.scale_xy[1].abs() < 1e-5 {
            continue;
        }
        if let LayerKind::Comp(spec) = &layer.kind {
            match crate::comp::item(layer, spec, i, &p, &view, assets, t, errors, stack) {
                Ok(Some(it)) => items.push(it),
                Ok(None) => {}
                Err(e) => errors.push(format!("layer \"{}\": {e:#}", layer.id)),
            }
            continue;
        }
        // captions pick their texture from the words; the line fades and rises as it comes in
        let mut cap = (1.0f32, 0.0f32);
        let got = match &layer.kind {
            crate::scene::LayerKind::Captions(c) => crate::captions::layer_tex(scene, assets, layer, c, t).map(|o| {
                o.map(|(k, tex, fade, dy)| {
                    cap = (fade, dy);
                    (k, tex)
                })
            }),
            _ => assets.layer_tex(layer, t),
        };
        let (key, tex) = match got {
            Ok(Some(x)) => x,
            Ok(None) => continue, // still loading (counted in assets.loading)
            Err(e) => {
                errors.push(format!("{e:#}"));
                continue;
            }
        };
        let m = view
            .then_after(&local_to_canvas(&p, tex.size))
            .then_after(&Affine::translate(-tex.origin[0], -tex.origin[1] + cap.1));
        let Some(inv) = m.invert() else { continue };
        let pre = Affine::translate(-tex.origin[0], -tex.origin[1] + cap.1);
        let Some((h, shade)) = turn(layer, &p, &view, tex.size, &pre, tex.w as f32, tex.h as f32) else { continue };
        let edge = edge_of(layer, &tex, 1.0);
        let shadow = layer.shadow.as_ref().filter(|_| tex.shadow.is_some() && edge.is_none()).map(|s| {
            // shadow offsets live on screen; the camera zoom scales them like the rest of the frame
            let off = view.apply_vec([s.dx.eval(t), s.dy.eval(t)]);
            ShadowDraw { offset: off, color: [s.color[0] as f32 / 255.0, s.color[1] as f32 / 255.0, s.color[2] as f32 / 255.0], alpha: s.alpha.eval(t).max(0.0) }
        });
        let glow = layer.glow.as_ref().filter(|_| tex.glow.is_some() && edge.is_none()).map(|g| ShadowDraw { offset: [0.0, 0.0], color: g.color.map(|c| c as f32 / 255.0), alpha: g.alpha.eval(t).max(0.0) }).filter(|g| g.alpha > 0.0);
        items.push(DrawItem { layer: i, key, lod: lod_for(&inv), tex, m, inv, opacity: p.opacity * cap.0, shadow, glow, blend: layer.blend, grade: layer.grade.as_ref().and_then(|g| g.at(t)), h, shade, comp: None, edge });
    }
    let fx = &scene.effects;
    FramePlan {
        width: ow,
        height: oh,
        res,
        background: [bg[0] as f32 / 255.0 * ba, bg[1] as f32 / 255.0 * ba, bg[2] as f32 / 255.0 * ba, ba],
        items,
        grain: fx.grain,
        grain_frame: ((t * fx.grain_fps.max(0.01)).floor().max(0.0) as u32) % 6,
        vignette: fx.vignette,
    }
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
