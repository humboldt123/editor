//! cutout-core: the scene format, keyframe evaluation, asset loading and the
//! CPU renderer shared by the `cutout` CLI and the editor.

pub mod anim;
pub mod assets;
pub mod captions;
pub mod component;
pub mod cpu;
pub mod cut;
pub mod dsp;
pub mod expr;
pub mod fx;
pub mod effects;
mod comp;
pub mod media;
#[cfg(feature = "gpu")]
pub mod gpu;
pub mod ingest;
pub mod library;
pub mod link;
pub mod loudnorm;
pub mod marks;
pub mod mix;
mod npzig;
pub mod parts;
pub mod plan;
pub mod prof;
pub mod probe;
pub mod project;
pub mod raster;
pub mod scene;
pub mod shader;
pub mod shape;
pub mod textfx;
pub mod words;

pub use anim::{Ease, Key, Track, Vec2};
pub use assets::Assets;
pub use plan::{Affine, Backend, FramePlan};
pub use scene::{Layer, LayerKind, Scene};

/// Render one frame on the CPU at `res` output px per canvas px.
pub fn render_still(scene: &Scene, assets: &mut Assets, t: f32, res: f32) -> (image::RgbaImage, Vec<String>) {
    let mut errs = vec![];
    let plan = plan::build(scene, assets, t, res, &mut errs);
    (cpu::render(&plan), errs)
}
