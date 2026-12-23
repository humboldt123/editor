//! Vector shapes (rect, ellipse, lines, polygons, bezier paths), gradient
//! fills, per-layer blend modes and glow. Shapes are rasterized with tiny-skia
//! into an ordinary layer texture, so both compositors just draw a texture.

use crate::anim::{Track, Vec2};
use crate::scene::Rgba;
use serde::{Deserialize, Serialize};

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}
fn is_false(b: &bool) -> bool {
    !*b
}
fn one_track() -> Track<f32> {
    Track::constant(1.0)
}
fn is_one_track(t: &Track<f32>) -> bool {
    t.is_const(&1.0)
}

// ---------------------------------------------------------------------------
// scene format

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum PathKind {
    /// `size` box, corners rounded by `radius`.
    #[default]
    Rect,
    /// Fills the `size` box.
    Ellipse,
    /// points[0] -> points[1] (more points make it a polyline).
    Line,
    /// Open path through the points.
    Polyline,
    /// Closed path through the points.
    Polygon,
    /// Quadratic beziers: p0, then (control, end) pairs.
    QuadBezier,
    /// Cubic beziers: p0, then (control1, control2, end) triples.
    Cubic,
}

impl PathKind {
    pub const ALL: [PathKind; 7] = [PathKind::Rect, PathKind::Ellipse, PathKind::Line, PathKind::Polyline, PathKind::Polygon, PathKind::QuadBezier, PathKind::Cubic];
    pub fn label(&self) -> &'static str {
        match self {
            PathKind::Rect => "rect",
            PathKind::Ellipse => "ellipse",
            PathKind::Line => "line",
            PathKind::Polyline => "polyline",
            PathKind::Polygon => "polygon",
            PathKind::QuadBezier => "quad bezier",
            PathKind::Cubic => "cubic bezier",
        }
    }
    /// Does the shape come from `points` (vs. the `size` box)?
    pub fn uses_points(&self) -> bool {
        !matches!(self, PathKind::Rect | PathKind::Ellipse)
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Cap {
    #[default]
    Butt,
    Round,
    Square,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Join {
    #[default]
    Miter,
    Round,
    Bevel,
}

/// A vector shape layer. Coordinates are layer px; `size` is the layer's box
/// (what the anchor and the stage outline use).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ShapeSpec {
    #[serde(default)]
    pub path: PathKind,
    /// The layer's box. For point shapes, [0, 0] means "the points' extent".
    /// Keyframeable (progress bars): a pair, keys or expressions.
    #[serde(default = "zero_size", skip_serializing_if = "is_zero_size")]
    pub size: Track<Vec2>,
    /// Each point is its own track, so single points can be keyed (brows, needles).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<Track<Vec2>>,
    /// Close a bezier path.
    #[serde(default, skip_serializing_if = "is_false")]
    pub closed: bool,
    /// Rect corner radius.
    #[serde(default, skip_serializing_if = "is_zero", deserialize_with = "crate::scene::de_num")]
    pub radius: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<Fill>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::scene::de_opt_rgba")]
    pub stroke: Option<Rgba>,
    /// Keyframeable (a number, keys or an expression).
    #[serde(default = "d_stroke_w")]
    pub stroke_width: Track<f32>,
    #[serde(default, skip_serializing_if = "is_butt")]
    pub cap: Cap,
    #[serde(default, skip_serializing_if = "is_miter")]
    pub join: Join,
    /// Draw-on: the fraction of the stroke drawn, from the path's start (0..1).
    #[serde(default = "one_track", skip_serializing_if = "is_one_track")]
    pub trim: Track<f32>,
    /// Gaussian feather in layer px (soft scrims and glows).
    #[serde(default, skip_serializing_if = "is_zero", deserialize_with = "crate::scene::de_num")]
    pub blur: f32,
    /// Dashed stroke: on, off, on, off… lengths in layer px.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dash: Vec<f32>,
    /// Where the dash pattern starts along the path (keyframeable: marching ants).
    #[serde(default = "zero_track", skip_serializing_if = "is_zero_track")]
    pub dash_offset: Track<f32>,
    /// Boolean ops on the fill, applied in order to the coverage: each is a
    /// shape (same fields: path, size, points, radius…) plus `op` and an
    /// `offset` in this layer's px. The stroke still follows the base path.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ops: Vec<ShapeOp>,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum BoolOp {
    #[default]
    Union,
    Subtract,
    Intersect,
    Xor,
}

/// One boolean op (see `ShapeSpec::ops`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ShapeOp {
    #[serde(default)]
    pub op: BoolOp,
    #[serde(default = "zero_size", skip_serializing_if = "is_zero_size")]
    pub offset: Track<Vec2>,
    #[serde(flatten)]
    pub shape: ShapeSpec,
}

fn zero_track() -> Track<f32> {
    Track::constant(0.0)
}
fn is_zero_track(t: &Track<f32>) -> bool {
    t.is_const(&0.0)
}
fn d_stroke_w() -> Track<f32> {
    Track::constant(4.0)
}
fn zero_size() -> Track<Vec2> {
    Track::constant([0.0, 0.0])
}
fn is_zero_size(t: &Track<Vec2>) -> bool {
    t.is_const(&[0.0, 0.0])
}
fn is_butt(c: &Cap) -> bool {
    *c == Cap::Butt
}
fn is_miter(j: &Join) -> bool {
    *j == Join::Miter
}

impl Default for ShapeSpec {
    fn default() -> Self {
        ShapeSpec {
            path: PathKind::Rect,
            size: Track::constant([200.0, 200.0]),
            points: vec![],
            closed: false,
            radius: 0.0,
            fill: Some(Fill::Color([214, 52, 40, 255])),
            stroke: None,
            stroke_width: d_stroke_w(),
            cap: Cap::Butt,
            join: Join::Miter,
            trim: one_track(),
            blur: 0.0,
            dash: vec![],
            dash_offset: zero_track(),
            ops: vec![],
        }
    }
}

/// A flat color, or a gradient. In JSON `[r,g,b,a]`, `{"linear": {...}}` or `{"radial": {...}}`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum Fill {
    Color(Rgba),
    Gradient(Gradient),
    /// A color that changes: keys `[{"t":0,"v":[r,g,b,a]}, ...]` or an expression.
    Keyed(Track<Rgba>),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Gradient {
    Linear(Linear),
    Radial(Radial),
    /// Fractal noise through the stops (paper grain, fog, fire, clouds).
    Noise(NoiseFill),
    /// Squares alternating the first and last stop colors.
    Checker(Checker),
    /// Bands along `angle`; each band runs through the stops.
    Stripes(Stripes),
    /// numpy grain: cell (col, row) of a `grid` is `default_rng(seed).random((rows, cols))[row, col]`.
    Nprand(NpFill),
    /// As `nprand` with `default_rng(seed).normal(size=(rows, cols))`, placed at `mean + sigma*z` along the stops.
    Npnormal(NpFill),
}

/// `{"npnormal": {"seed": 7, "grid": [270, 480], "scale": 4, "mean": 0.5, "sigma": 0.15, "fps": 30}}`:
/// numpy's random field drawn natively (row-major, like `rng.random((h, w))`),
/// one cell per `scale` layer px, read through the stops.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct NpFill {
    #[serde(default)]
    pub seed: u64,
    /// [cols, rows] of the array.
    pub grid: [u32; 2],
    /// Layer px per cell (nearest-neighbour upscale).
    #[serde(default = "d_one_px")]
    pub scale: f32,
    /// npnormal: stop position = mean + sigma * z.
    #[serde(default = "d_half", skip_serializing_if = "is_half")]
    pub mean: f32,
    #[serde(default = "d_sigma", skip_serializing_if = "is_sigma")]
    pub sigma: f32,
    /// A new field every 1/fps s (seed + frame); 0 = still.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fps: f32,
    #[serde(default = "d_grey_stops")]
    pub stops: Vec<Stop>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub invert: bool,
}
fn d_one_px() -> f32 {
    1.0
}
fn d_half() -> f32 {
    0.5
}
fn is_half(v: &f32) -> bool {
    *v == 0.5
}
fn d_sigma() -> f32 {
    0.15
}
fn is_sigma(v: &f32) -> bool {
    *v == 0.15
}

impl NpFill {
    fn seed_at(&self, time: f32) -> u64 {
        self.seed + if self.fps > 0.0 { (time * self.fps + 1e-4).floor().max(0.0) as u64 } else { 0 }
    }
    fn cell(&self, p: Vec2) -> u64 {
        let s = self.scale.abs().max(1e-3);
        let (cols, rows) = (self.grid[0].max(1) as i64, self.grid[1].max(1) as i64);
        let c = ((p[0] / s).floor() as i64).clamp(0, cols - 1);
        let r = ((p[1] / s).floor() as i64).clamp(0, rows - 1);
        (r * cols + c) as u64
    }
    fn value(&self, normal: bool, seed: u64, i: u64) -> f32 {
        if normal {
            self.mean + self.sigma * crate::expr::np_normal_at(seed, i) as f32
        } else {
            crate::expr::np_uniform_at(seed, i) as f32
        }
    }
    /// Every cell's stop position, row-major.
    fn grid_at(&self, normal: bool, time: f32) -> Vec<f32> {
        let seed = self.seed_at(time);
        let n = self.grid[0].max(1) as u64 * self.grid[1].max(1) as u64;
        let mut r = crate::expr::NpRng::new(seed);
        (0..n).map(|_| if normal { self.mean + self.sigma * r.next_normal() as f32 } else { r.next_double() as f32 }).collect()
    }
}

/// `{"noise": {"scale": 120, "octaves": 4, "stops": [...], "speed": 0.5}}`
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct NoiseFill {
    /// Feature size, layer px.
    #[serde(default = "d_noise_scale")]
    pub scale: f32,
    #[serde(default = "d_octaves")]
    pub octaves: u32,
    #[serde(default = "d_grey_stops")]
    pub stops: Vec<Stop>,
    /// How fast it changes (noise z per second); 0 = still.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub speed: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub seed: f32,
    /// Stretch: [sx, sy] multiplies the scale per axis (long streaks of fog).
    #[serde(default = "d_stretch", skip_serializing_if = "is_unit2")]
    pub stretch: Vec2,
    #[serde(default, skip_serializing_if = "is_false")]
    pub invert: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Checker {
    /// Square size, layer px.
    #[serde(default = "d_cell")]
    pub size: f32,
    #[serde(default = "d_grey_stops")]
    pub stops: Vec<Stop>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub invert: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Stripes {
    /// One band (light to dark and back through the stops), layer px.
    #[serde(default = "d_cell")]
    pub width: f32,
    /// Degrees; 0 = vertical bands.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub angle: f32,
    #[serde(default = "d_grey_stops")]
    pub stops: Vec<Stop>,
    /// Bands drift this many px per second.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub speed: f32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub invert: bool,
}
fn d_noise_scale() -> f32 {
    120.0
}
fn d_octaves() -> u32 {
    4
}
fn d_cell() -> f32 {
    40.0
}
fn d_stretch() -> Vec2 {
    [1.0, 1.0]
}
fn is_unit2(v: &Vec2) -> bool {
    *v == [1.0, 1.0]
}
fn d_grey_stops() -> Vec<Stop> {
    vec![(0.0, [0, 0, 0, 255]), (1.0, [255, 255, 255, 255])]
}

/// `[position 0..1, [r, g, b, a]]`
pub type Stop = (f32, Rgba);

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Linear {
    /// Layer px where position 0 and 1 are.
    pub from: Vec2,
    pub to: Vec2,
    pub stops: Vec<Stop>,
    /// Read the stops back to front.
    #[serde(default, skip_serializing_if = "is_false")]
    pub invert: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Radial {
    /// Layer px.
    pub center: Vec2,
    /// px, or [rx, ry] for an ellipse.
    pub radius: Radius,
    pub stops: Vec<Stop>,
    /// Read the stops back to front: a hole in the middle (spotlight).
    #[serde(default, skip_serializing_if = "is_false")]
    pub invert: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum Radius {
    Round(f32),
    Oval(Vec2),
}
impl Radius {
    pub fn xy(&self) -> Vec2 {
        match *self {
            Radius::Round(r) => [r, r],
            Radius::Oval(v) => v,
        }
    }
}

impl Fill {
    /// Straight-alpha 0..1 color at layer px p.
    pub fn at(&self, p: Vec2) -> [f32; 4] {
        match self {
            Fill::Color(c) => c.map(|v| v as f32 / 255.0),
            Fill::Gradient(g) => g.at(p),
            Fill::Keyed(k) => k.eval(0.0).map(|v| v as f32 / 255.0),
        }
    }
    /// The fill at time t (keyed colors resolved to a flat color).
    pub fn at_time(&self, t: f32) -> Fill {
        match self {
            Fill::Keyed(k) => Fill::Color(k.eval(t)),
            f => f.clone(),
        }
    }
    /// Does it change over time (noise or stripes with a speed)?
    pub fn animated(&self) -> bool {
        match self {
            Fill::Keyed(k) => k.is_animated() || k.has_expr(),
            Fill::Gradient(Gradient::Nprand(n) | Gradient::Npnormal(n)) => n.fps > 0.0,
            _ => matches!(self, Fill::Gradient(Gradient::Noise(NoiseFill { speed, .. }) | Gradient::Stripes(Stripes { speed, .. })) if *speed != 0.0),
        }
    }
    pub fn is_color(&self) -> bool {
        matches!(self, Fill::Color(_))
    }
}

impl Gradient {
    pub fn stops(&self) -> &Vec<Stop> {
        match self {
            Gradient::Linear(l) => &l.stops,
            Gradient::Radial(r) => &r.stops,
            Gradient::Noise(n) => &n.stops,
            Gradient::Checker(c) => &c.stops,
            Gradient::Stripes(c) => &c.stops,
            Gradient::Nprand(c) | Gradient::Npnormal(c) => &c.stops,
        }
    }
    pub fn stops_mut(&mut self) -> &mut Vec<Stop> {
        match self {
            Gradient::Linear(l) => &mut l.stops,
            Gradient::Radial(r) => &mut r.stops,
            Gradient::Noise(n) => &mut n.stops,
            Gradient::Checker(c) => &mut c.stops,
            Gradient::Stripes(c) => &mut c.stops,
            Gradient::Nprand(c) | Gradient::Npnormal(c) => &mut c.stops,
        }
    }
    fn invert(&self) -> bool {
        match self {
            Gradient::Linear(l) => l.invert,
            Gradient::Radial(r) => r.invert,
            Gradient::Noise(n) => n.invert,
            Gradient::Checker(c) => c.invert,
            Gradient::Stripes(c) => c.invert,
            Gradient::Nprand(c) | Gradient::Npnormal(c) => c.invert,
        }
    }
    /// Gradient position (before invert) at layer px p and time `time`.
    fn pos(&self, p: Vec2, time: f32) -> f32 {
        match self {
            Gradient::Nprand(n) => n.value(false, n.seed_at(time), n.cell(p)),
            Gradient::Npnormal(n) => n.value(true, n.seed_at(time), n.cell(p)),
            Gradient::Noise(n) => {
                let sx = (n.scale * n.stretch[0]).abs().max(0.5) as f64;
                let sy = (n.scale * n.stretch[1]).abs().max(0.5) as f64;
                let z = (time * n.speed) as f64 + n.seed as f64 * 7.77;
                0.5 + 0.5 * crate::expr::fbm3(p[0] as f64 / sx, p[1] as f64 / sy, z, n.octaves.clamp(1, 10)) as f32 * 1.2
            }
            Gradient::Checker(c) => {
                let s = c.size.abs().max(0.5);
                (((p[0] / s).floor() + (p[1] / s).floor()) as i64).rem_euclid(2) as f32
            }
            Gradient::Stripes(st) => {
                let (sn, cs) = st.angle.to_radians().sin_cos();
                let d = p[0] * cs + p[1] * sn - time * st.speed;
                let w = st.width.abs().max(0.5);
                let f = (d / w).rem_euclid(1.0);
                // there and back, so bands have no hard seam
                1.0 - (2.0 * f - 1.0).abs()
            }
            Gradient::Linear(l) => {
                let d = [l.to[0] - l.from[0], l.to[1] - l.from[1]];
                let n = d[0] * d[0] + d[1] * d[1];
                if n < 1e-9 {
                    return 0.0;
                }
                ((p[0] - l.from[0]) * d[0] + (p[1] - l.from[1]) * d[1]) / n
            }
            Gradient::Radial(r) => {
                let [rx, ry] = r.radius.xy();
                let dx = (p[0] - r.center[0]) / rx.abs().max(1e-6);
                let dy = (p[1] - r.center[1]) / ry.abs().max(1e-6);
                (dx * dx + dy * dy).sqrt()
            }
        }
    }
    /// Straight-alpha 0..1 color at layer px p. Stops interpolate premultiplied,
    /// so fading to transparent never darkens the edge.
    pub fn at(&self, p: Vec2) -> [f32; 4] {
        self.at_t(p, 0.0)
    }
    pub fn at_t(&self, p: Vec2, time: f32) -> [f32; 4] {
        let inv = self.invert();
        let mut t = self.pos(p, time).clamp(0.0, 1.0);
        if inv {
            t = 1.0 - t;
        }
        eval_stops(&sorted_stops(self.stops()), t)
    }

    /// As `at`, with the stops pre-sorted (for per-pixel loops).
    fn at_sorted(&self, p: Vec2, sorted: &[Stop], time: f32) -> [f32; 4] {
        let inv = self.invert();
        let mut t = self.pos(p, time).clamp(0.0, 1.0);
        if inv {
            t = 1.0 - t;
        }
        eval_stops(sorted, t)
    }
}

/// Stops sorted by position (eval_stops wants them sorted).
pub fn sorted_stops(stops: &[Stop]) -> Vec<Stop> {
    let mut v = stops.to_vec();
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    v
}

/// Color at t of stops already sorted by position.
pub fn eval_stops(v: &[Stop], t: f32) -> [f32; 4] {
    let pm = |c: &Rgba| {
        let a = c[3] as f32 / 255.0;
        [c[0] as f32 / 255.0 * a, c[1] as f32 / 255.0 * a, c[2] as f32 / 255.0 * a, a]
    };
    let un = |c: [f32; 4]| if c[3] > 1e-6 { [c[0] / c[3], c[1] / c[3], c[2] / c[3], c[3]] } else { [0.0; 4] };
    if v.is_empty() {
        return [0.0; 4];
    }
    if t <= v[0].0 {
        return un(pm(&v[0].1));
    }
    for w in v.windows(2) {
        let (a, b) = (w[0], w[1]);
        if t <= b.0 {
            let span = (b.0 - a.0).max(1e-6);
            let k = ((t - a.0) / span).clamp(0.0, 1.0);
            let (ca, cb) = (pm(&a.1), pm(&b.1));
            return un([0, 1, 2, 3].map(|i| ca[i] + (cb[i] - ca[i]) * k));
        }
    }
    un(pm(&v[v.len() - 1].1))
}

/// How a layer combines with what's under it. Separable W3C blend modes on
/// premultiplied color: r = s(1-da) + d(1-sa) + sa*da*B(Cs, Cd).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Blend {
    #[default]
    Normal,
    Multiply,
    /// Linear dodge: colors add (film burns, light leaks).
    Add,
    Screen,
    Difference,
    /// The brighter of the two per channel (np.maximum: iblis film burn).
    Lighten,
    /// The darker of the two per channel.
    Darken,
    /// Multiply the darks, screen the lights (of what's below).
    Overlay,
}
impl Blend {
    pub const ALL: [Blend; 8] = [Blend::Normal, Blend::Multiply, Blend::Add, Blend::Screen, Blend::Difference, Blend::Lighten, Blend::Darken, Blend::Overlay];
    pub fn is_normal(&self) -> bool {
        *self == Blend::Normal
    }
    pub fn label(&self) -> &'static str {
        match self {
            Blend::Normal => "normal",
            Blend::Multiply => "multiply",
            Blend::Add => "add",
            Blend::Screen => "screen",
            Blend::Difference => "difference",
            Blend::Lighten => "lighten",
            Blend::Darken => "darken",
            Blend::Overlay => "overlay",
        }
    }
    /// Index passed to the GPU shader.
    pub fn code(&self) -> f32 {
        Blend::ALL.iter().position(|b| b == self).unwrap() as f32
    }
    /// Blend premultiplied src s over premultiplied dst d (both 0..1). The
    /// WGSL fs_blend does exactly this.
    #[inline]
    pub fn apply(&self, s: [f32; 4], d: [f32; 4]) -> [f32; 4] {
        let (sa, da) = (s[3], d[3]);
        let ra = sa + da * (1.0 - sa);
        let mut r = [0.0, 0.0, 0.0, ra];
        for c in 0..3 {
            r[c] = match self {
                Blend::Normal => s[c] + d[c] * (1.0 - sa),
                Blend::Multiply => s[c] * (1.0 - da) + d[c] * (1.0 - sa) + s[c] * d[c],
                Blend::Add => (s[c] + d[c]).min(ra),
                Blend::Screen => s[c] + d[c] - s[c] * d[c],
                Blend::Difference => s[c] + d[c] - 2.0 * (s[c] * da).min(d[c] * sa),
                Blend::Lighten => (s[c] * da).max(d[c] * sa) + s[c] * (1.0 - da) + d[c] * (1.0 - sa),
                Blend::Darken => (s[c] * da).min(d[c] * sa) + s[c] * (1.0 - da) + d[c] * (1.0 - sa),
                Blend::Overlay => {
                    let o = if 2.0 * d[c] <= da { 2.0 * s[c] * d[c] } else { sa * da - 2.0 * (da - d[c]) * (sa - s[c]) };
                    o + s[c] * (1.0 - da) + d[c] * (1.0 - sa)
                }
            };
        }
        r
    }
}

/// A blurred, colored halo of the layer's alpha drawn behind it (the kits'
/// glow_layer). `radius` is the blur sigma in layer px; `alpha` multiplies the
/// blurred mask and may go past 1 for a hotter glow (clamped per pixel).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Glow {
    #[serde(default = "d_glow_col", deserialize_with = "crate::scene::de_rgb")]
    pub color: [u8; 3],
    #[serde(default = "d_glow_r")]
    pub radius: f32,
    #[serde(default = "one_track")]
    pub alpha: Track<f32>,
}
fn d_glow_col() -> [u8; 3] {
    [255, 220, 120]
}
fn d_glow_r() -> f32 {
    18.0
}
impl Default for Glow {
    fn default() -> Self {
        Glow { color: d_glow_col(), radius: d_glow_r(), alpha: one_track() }
    }
}

// ---------------------------------------------------------------------------
// geometry

/// A shape with its tracks evaluated at one time: what its texture depends on
/// (serialized into the texture key).
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ShapeAt<'a> {
    pub spec: &'a ShapeSpec,
    pub points: Vec<Vec2>,
    pub trim: f32,
    pub stroke_width: f32,
    /// The layer box at this time.
    pub size: Vec2,
    /// Scene time, for fills that move (0 otherwise, so the texture key holds still).
    #[serde(skip_serializing_if = "is_zero")]
    pub time: f32,
    #[serde(skip_serializing_if = "is_zero")]
    pub dash_offset: f32,
    /// The fill with keyed / expression colors resolved (in the layer's
    /// expression scope, so repeater copies differ).
    pub fill: Option<Fill>,
    /// Boolean op shapes at this time, with their offsets.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ops: Vec<(BoolOp, Vec2, ShapeAt<'a>)>,
}

impl ShapeSpec {
    /// The shape at t. Point expressions see `i` (point index), `n` (count)
    /// and `u` = i/(n-1); the repeater copy index is `copy`.
    pub fn at(&self, t: f32) -> ShapeAt<'_> {
        let n = self.points.len();
        let sc = crate::expr::scope();
        let points = self
            .points
            .iter()
            .enumerate()
            .map(|(k, p)| {
                if p.has_expr() {
                    let u = if n > 1 { k as f32 / (n - 1) as f32 } else { 0.0 };
                    crate::expr::with_scope(crate::expr::Scope { i: k as f32, n: n as f32, u, ..sc }, || p.eval(t))
                } else {
                    p.eval(t)
                }
            })
            .collect();
        let time = if self.fill.as_ref().map_or(false, |f| f.animated()) { t } else { 0.0 };
        let ops = self.ops.iter().map(|o| (o.op, o.offset.eval(t), o.shape.at(t))).collect();
        let fill = self.fill.as_ref().map(|f| f.at_time(t));
        ShapeAt { spec: self, fill, points, trim: self.trim.eval(t).clamp(0.0, 1.0), stroke_width: self.stroke_width.eval(t).max(0.0), size: self.box_size_at(t), time, dash_offset: self.dash_offset.eval(t), ops }
    }
    /// The layer box: `size`, or for point shapes with no size, the extent of
    /// every key of every point (so the anchor doesn't drift while it morphs).
    /// The layer box at t=0 (see `box_size_at`).
    pub fn box_size(&self) -> Vec2 {
        self.box_size_at(0.0)
    }
    pub fn box_size_at(&self, t: f32) -> Vec2 {
        let size = self.size.eval(t);
        if size != [0.0, 0.0] || !self.path.uses_points() {
            return [size[0].max(1.0), size[1].max(1.0)];
        }
        let mut m = [1.0f32, 1.0];
        for k in self.points.iter().flat_map(|p| p.keys.iter()) {
            m[0] = m[0].max(k.v[0]);
            m[1] = m[1].max(k.v[1]);
        }
        m
    }
    pub fn animated(&self) -> bool {
        self.trim.is_animated() || self.trim.has_expr() || self.size.is_animated() || self.size.has_expr() || self.fill.as_ref().map_or(false, |f| f.animated()) || self.stroke_width.is_animated() || self.stroke_width.has_expr() || self.points.iter().any(|p| p.is_animated() || p.has_expr())
            || self.dash_offset.is_animated()
            || self.dash_offset.has_expr()
            || self.ops.iter().any(|o| o.offset.is_animated() || o.offset.has_expr() || o.shape.animated())
    }
}

/// A flattened subpath.
struct Poly {
    pts: Vec<Vec2>,
    closed: bool,
}

fn dist(a: Vec2, b: Vec2) -> f32 {
    ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt()
}

fn flatten(s: &ShapeAt) -> Vec<Poly> {
    let sp = s.spec;
    let p = &s.points;
    let [w, h] = s.size;
    // rect/ellipse strokes sit inside the box, like PIL's outline
    let inset = if sp.stroke.is_some() && s.stroke_width > 0.0 { s.stroke_width / 2.0 } else { 0.0 };
    match sp.path {
        PathKind::Rect => {
            let (x0, y0, x1, y1) = (inset, inset, w - inset, h - inset);
            let r = (sp.radius - inset).max(0.0).min((x1 - x0) / 2.0).min((y1 - y0) / 2.0);
            let mut pts = vec![];
            if r <= 0.01 {
                // start at the top-left going clockwise
                pts.extend([[x0, y0], [x1, y0], [x1, y1], [x0, y1]]);
            } else {
                let n = ((r * std::f32::consts::FRAC_PI_2) / 2.0).ceil().clamp(4.0, 64.0) as usize;
                let corners = [([x1 - r, y0 + r], -90.0f32), ([x1 - r, y1 - r], 0.0), ([x0 + r, y1 - r], 90.0), ([x0 + r, y0 + r], 180.0)];
                pts.push([x0 + r, y0]);
                for (c, a0) in corners {
                    for i in 0..=n {
                        let a = (a0 + 90.0 * i as f32 / n as f32).to_radians();
                        pts.push([c[0] + r * a.cos(), c[1] + r * a.sin()]);
                    }
                }
            }
            vec![Poly { pts, closed: true }]
        }
        PathKind::Ellipse => {
            let (rx, ry) = (((w - 2.0 * inset) / 2.0).max(0.0), ((h - 2.0 * inset) / 2.0).max(0.0));
            let (cx, cy) = (w / 2.0, h / 2.0);
            let per = std::f32::consts::TAU * ((rx * rx + ry * ry) / 2.0).sqrt();
            let n = (per / 2.0).ceil().clamp(24.0, 1440.0) as usize;
            // from 12 o'clock, clockwise (draw-on goes round like a clock hand)
            let pts = (0..n)
                .map(|i| {
                    let a = (i as f32 / n as f32) * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
                    [cx + rx * a.cos(), cy + ry * a.sin()]
                })
                .collect();
            vec![Poly { pts, closed: true }]
        }
        PathKind::Line | PathKind::Polyline => vec![Poly { pts: p.clone(), closed: false }],
        PathKind::Polygon => vec![Poly { pts: p.clone(), closed: true }],
        PathKind::QuadBezier | PathKind::Cubic => {
            let step = if sp.path == PathKind::Cubic { 3 } else { 2 };
            let mut pts: Vec<Vec2> = p.first().copied().into_iter().collect();
            let mut i = 0;
            while i + step < p.len() {
                let seg = &p[i..=i + step];
                let len: f32 = seg.windows(2).map(|w| dist(w[0], w[1])).sum();
                let n = (len / 3.0).ceil().clamp(4.0, 256.0) as usize;
                for k in 1..=n {
                    let u = k as f32 / n as f32;
                    let v = 1.0 - u;
                    let q = if step == 3 {
                        let (a, b, c, d) = (v * v * v, 3.0 * v * v * u, 3.0 * v * u * u, u * u * u);
                        [0, 1].map(|j| a * seg[0][j] + b * seg[1][j] + c * seg[2][j] + d * seg[3][j])
                    } else {
                        let (a, b, c) = (v * v, 2.0 * v * u, u * u);
                        [0, 1].map(|j| a * seg[0][j] + b * seg[1][j] + c * seg[2][j])
                    };
                    pts.push(q);
                }
                i += step;
            }
            vec![Poly { pts, closed: sp.closed }]
        }
    }
}

/// The shape's outline as closed polygons in layer px (masks fill these).
pub fn outline(s: &ShapeAt) -> Vec<Vec<Vec2>> {
    flatten(s).into_iter().map(|p| p.pts).collect()
}

/// The first `frac` of the polylines' total length.
fn trim(polys: &[Poly], frac: f32) -> Vec<Poly> {
    if frac >= 1.0 {
        return polys.iter().map(|p| Poly { pts: p.pts.clone(), closed: p.closed }).collect();
    }
    let segs = |p: &Poly| -> Vec<(Vec2, Vec2)> {
        let mut v: Vec<(Vec2, Vec2)> = p.pts.windows(2).map(|w| (w[0], w[1])).collect();
        if p.closed && p.pts.len() > 2 {
            v.push((*p.pts.last().unwrap(), p.pts[0]));
        }
        v
    };
    let total: f32 = polys.iter().flat_map(|p| segs(p)).map(|(a, b)| dist(a, b)).sum();
    let mut left = total * frac.max(0.0);
    let mut out = vec![];
    for p in polys {
        if left <= 0.0 {
            break;
        }
        let mut pts = vec![];
        for (a, b) in segs(p) {
            if pts.is_empty() {
                pts.push(a);
            }
            let l = dist(a, b);
            if l <= left {
                pts.push(b);
                left -= l;
            } else {
                let k = left / l.max(1e-9);
                pts.push([a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k]);
                left = 0.0;
                break;
            }
        }
        out.push(Poly { pts, closed: false });
    }
    out
}

fn to_path(polys: &[Poly], dx: f32, dy: f32) -> Option<tiny_skia::Path> {
    let mut pb = tiny_skia::PathBuilder::new();
    for p in polys {
        let Some(first) = p.pts.first() else { continue };
        pb.move_to(first[0] + dx, first[1] + dy);
        for q in &p.pts[1..] {
            pb.line_to(q[0] + dx, q[1] + dy);
        }
        if p.closed {
            pb.close();
        }
    }
    pb.finish()
}

/// Fill a path's coverage with `fill` (flat or gradient, in layer px; the
/// pixmap's (0,0) is layer px `-off`) over what's in `pm`.
pub fn fill_path(pm: &mut tiny_skia::Pixmap, path: &tiny_skia::Path, fill: &Fill, off: Vec2, time: f32) {
    let fill = &fill.at_time(time);
    if let Fill::Color(c) = fill {
        let mut p = tiny_skia::Paint::default();
        p.set_color_rgba8(c[0], c[1], c[2], c[3]);
        p.anti_alias = true;
        pm.fill_path(path, &p, tiny_skia::FillRule::Winding, tiny_skia::Transform::identity(), None);
        return;
    }
    let (w, h) = (pm.width(), pm.height());
    let Some(mut mask) = tiny_skia::Mask::new(w, h) else { return };
    mask.fill_path(path, tiny_skia::FillRule::Winding, true, tiny_skia::Transform::identity());
    let Fill::Gradient(g) = fill else { return };
    let sorted = sorted_stops(g.stops());
    let m = mask.data();
    let wu = w as usize;
    // numpy fields: the whole array once, in draw order
    let np = match g {
        Gradient::Nprand(n) => Some((n, n.grid_at(false, time))),
        Gradient::Npnormal(n) => Some((n, n.grid_at(true, time))),
        _ => None,
    };
    use rayon::prelude::*;
    pm.data_mut().par_chunks_mut(wu * 4).enumerate().for_each(|(y, row)| {
        for x in 0..wu {
            let cov = m[y * wu + x] as f32 / 255.0;
            if cov <= 0.0 {
                continue;
            }
            let lp = [x as f32 + 0.5 - off[0], y as f32 + 0.5 - off[1]];
            let c = match &np {
                Some((n, grid)) => {
                    let v = grid[n.cell(lp) as usize].clamp(0.0, 1.0);
                    eval_stops(&sorted, if n.invert { 1.0 - v } else { v })
                }
                None => g.at_sorted(lp, &sorted, time),
            };
            let a = c[3] * cov;
            let px = &mut row[x * 4..x * 4 + 4];
            // premultiplied src over premultiplied dst
            for k in 0..3 {
                px[k] = (c[k] * a * 255.0 + px[k] as f32 * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
            }
            px[3] = (a * 255.0 + px[3] as f32 * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
        }
    });
}

/// Rasterize a shape at one time. Returns the image (straight alpha) and where
/// the layer's (0,0) sits in it.
///
/// `tight`: the picture covers only the drawn pixels (its origin can be
/// negative: the box's corner lies outside), else the whole box and anything past it.
pub fn rasterize(s: &ShapeAt, tight: bool) -> Option<(image::RgbaImage, Vec2)> {
    let sp = s.spec;
    let polys = flatten(s);
    let size = s.size;
    let sw = if sp.stroke.is_some() { s.stroke_width.max(0.0) } else { 0.0 };
    let reach = match sp.join {
        Join::Miter => sw * 2.0,
        _ => sw / 2.0,
    }
    .max(if sp.cap == Cap::Butt { 0.0 } else { sw / 2.0 })
        + sp.blur * 3.0
        + 2.0;
    let (mut x0, mut y0, mut x1, mut y1) = if tight { (f32::MAX, f32::MAX, f32::MIN, f32::MIN) } else { (0.0f32, 0.0f32, size[0], size[1]) };
    let op_polys: Vec<(BoolOp, Vec<Poly>)> = s
        .ops
        .iter()
        .map(|(op, d, a)| (*op, flatten(a).into_iter().map(|p| Poly { pts: p.pts.iter().map(|q| [q[0] + d[0], q[1] + d[1]]).collect(), closed: true }).collect()))
        .collect();
    for q in polys.iter().flat_map(|p| p.pts.iter()).chain(op_polys.iter().filter(|o| matches!(o.0, BoolOp::Union | BoolOp::Xor)).flat_map(|o| o.1.iter()).flat_map(|p| p.pts.iter())) {
        x0 = x0.min(q[0]);
        y0 = y0.min(q[1]);
        x1 = x1.max(q[0]);
        y1 = y1.max(q[1]);
    }
    if x0 > x1 || y0 > y1 {
        // nothing drawn
        (x0, y0, x1, y1) = (0.0, 0.0, 0.0, 0.0);
    }
    let (x0, y0) = ((x0 - reach).floor(), (y0 - reach).floor());
    let (x1, y1) = ((x1 + reach).ceil(), (y1 + reach).ceil());
    let (w, h) = ((x1 - x0).max(1.0) as u32, (y1 - y0).max(1.0) as u32);
    if w as u64 * h as u64 > 12000 * 12000 {
        return None;
    }
    let mut pm = tiny_skia::Pixmap::new(w, h)?;
    let off = [-x0, -y0];
    if let Some(fill) = &s.fill {
        let closed: Vec<Poly> = polys.iter().map(|p| Poly { pts: p.pts.clone(), closed: true }).collect();
        if op_polys.is_empty() {
            if let Some(path) = to_path(&closed, off[0], off[1]) {
                fill_path(&mut pm, &path, fill, off, s.time);
            }
        } else {
            // combine coverages, then paint the fill through the result
            let cover = |ps: &[Poly]| -> Vec<f32> {
                let mut m = tiny_skia::Mask::new(w, h).unwrap();
                if let Some(path) = to_path(ps, off[0], off[1]) {
                    m.fill_path(&path, tiny_skia::FillRule::Winding, true, tiny_skia::Transform::identity());
                }
                m.data().iter().map(|&v| v as f32 / 255.0).collect()
            };
            let mut a = cover(&closed);
            for (op, ps) in &op_polys {
                let b = cover(ps);
                for (x, y) in a.iter_mut().zip(b) {
                    *x = match op {
                        BoolOp::Union => *x + y - *x * y,
                        BoolOp::Subtract => *x * (1.0 - y),
                        BoolOp::Intersect => *x * y,
                        BoolOp::Xor => *x + y - 2.0 * *x * y,
                    };
                }
            }
            if let Some(rect) = tiny_skia::Rect::from_xywh(0.0, 0.0, w as f32, h as f32) {
                fill_path(&mut pm, &tiny_skia::PathBuilder::from_rect(rect), fill, off, s.time);
            }
            for (px, k) in pm.data_mut().chunks_exact_mut(4).zip(a) {
                for c in px.iter_mut() {
                    *c = (*c as f32 * k).round() as u8;
                }
            }
        }
    }
    if let (Some(c), true) = (sp.stroke, sw > 0.0 && s.trim > 0.0) {
        let tp = trim(&polys, s.trim);
        if let Some(path) = to_path(&tp, off[0], off[1]) {
            let mut p = tiny_skia::Paint::default();
            p.set_color_rgba8(c[0], c[1], c[2], c[3]);
            p.anti_alias = true;
            let stroke = tiny_skia::Stroke {
                width: sw,
                line_cap: match sp.cap {
                    Cap::Butt => tiny_skia::LineCap::Butt,
                    Cap::Round => tiny_skia::LineCap::Round,
                    Cap::Square => tiny_skia::LineCap::Square,
                },
                line_join: match sp.join {
                    Join::Miter => tiny_skia::LineJoin::Miter,
                    Join::Round => tiny_skia::LineJoin::Round,
                    Join::Bevel => tiny_skia::LineJoin::Bevel,
                },
                dash: if !sp.dash.is_empty() && sp.dash.iter().all(|d| *d >= 0.0) && sp.dash.iter().any(|d| *d > 0.0) {
                    let mut d = sp.dash.clone();
                    if d.len() % 2 == 1 {
                        d.extend_from_within(..);
                    }
                    tiny_skia::StrokeDash::new(d, s.dash_offset)
                } else {
                    None
                },
                ..Default::default()
            };
            pm.stroke_path(&path, &p, &stroke, tiny_skia::Transform::identity(), None);
        }
    }
    if sp.blur > 0.05 {
        // blur premultiplied channels, so edges fade without dark fringes
        let (wu, hu) = (w as usize, h as usize);
        use rayon::prelude::*;
        let data = pm.data_mut();
        let chans: Vec<Vec<f32>> = (0..4)
            .into_par_iter()
            .map(|c| {
                let mut ch: Vec<f32> = data.iter().skip(c).step_by(4).map(|&v| v as f32).collect();
                crate::raster::blur(&mut ch, wu, hu, sp.blur);
                ch
            })
            .collect();
        for (c, ch) in chans.iter().enumerate() {
            for (i, v) in ch.iter().enumerate() {
                data[i * 4 + c] = v.round().clamp(0.0, 255.0) as u8;
            }
        }
        // keep premultiplied invariants after rounding
        for px in data.chunks_exact_mut(4) {
            for k in 0..3 {
                px[k] = px[k].min(px[3]);
            }
        }
    }
    Some((crate::raster::pixmap_to_image(&pm), off))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tight_raster_is_the_drawn_part() {
        let s: ShapeSpec = serde_json::from_str(r#"{"path":"line","points":[[500,800],[600,500]],"size":[1080,1920],"stroke":[200,40,40,255],"stroke_width":9}"#).unwrap();
        let (full, fo) = rasterize(&s.at(0.0), false).unwrap();
        let (tight, to) = rasterize(&s.at(0.0), true).unwrap();
        assert!(full.width() >= 1080 && full.height() >= 1920);
        assert!(tight.width() <= 140 && tight.height() <= 340, "{}x{}", tight.width(), tight.height());
        // the same pixels, the tight picture's corner at layer px -to
        let (dx, dy) = ((fo[0] - to[0]) as u32, (fo[1] - to[1]) as u32);
        let mut lit = 0;
        for (x, y, p) in tight.enumerate_pixels() {
            assert_eq!(p, full.get_pixel(x + dx, y + dy));
            lit += (p[3] > 0) as u32;
        }
        let lit_full = full.pixels().filter(|p| p[3] > 0).count() as u32;
        assert_eq!(lit, lit_full);
    }
    #[test]
    fn serde_and_blend() {
        let s: ShapeSpec = serde_json::from_str(r#"{"path":"polyline","points":[[0,0],[{"t":0,"v":[10,0]},{"t":1,"v":[20,10]}]],"stroke":[0,0,0,255],"trim":[{"t":0,"v":0},{"t":1,"v":1}]}"#).unwrap();
        assert_eq!(s.at(0.5).points[1], [15.0, 5.0]);
        assert_eq!(s.box_size(), [20.0, 10.0]);
        let f: Fill = serde_json::from_str(r#"{"radial":{"center":[0,0],"radius":[10,20],"stops":[[0,[0,0,0,0]],[1,[0,0,0,255]]],"invert":true}}"#).unwrap();
        assert!((f.at([0.0, 0.0])[3] - 1.0).abs() < 1e-4);
        assert!(f.at([10.0, 0.0])[3] < 1e-4);
        let c: Fill = serde_json::from_str("[1,2,3,4]").unwrap();
        assert_eq!(c, Fill::Color([1, 2, 3, 4]));
        // multiply by white over opaque dst keeps dst; difference with itself is black
        let d = [0.3, 0.5, 0.7, 1.0];
        assert_eq!(Blend::Multiply.apply([1.0, 1.0, 1.0, 1.0], d), d);
        assert_eq!(Blend::Difference.apply(d, d), [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(Blend::Normal.apply([0.0; 4], d), d);
    }
}

// ---------------------------------------------------------------------------
// validation (cutout check)

fn check_fill(id: &str, f: &Fill, out: &mut Vec<String>) {
    let Fill::Gradient(g) = f else { return };
    let stops = g.stops();
    if stops.is_empty() {
        out.push(format!("{id}: gradient has no stops"));
    }
    if stops.iter().any(|s| !(0.0..=1.0).contains(&s.0)) {
        out.push(format!("{id}: gradient stop positions should be within 0..1"));
    }
    match g {
        Gradient::Linear(l) if l.from == l.to => out.push(format!("{id}: linear gradient `from` and `to` are the same point")),
        Gradient::Radial(r) if r.radius.xy().iter().any(|v| *v <= 0.0) => out.push(format!("{id}: radial gradient radius must be > 0")),
        _ => {}
    }
}

/// Problems with a layer's shape / fill / blend / glow fields, for `cutout check`.
pub fn check_layer(l: &crate::scene::Layer) -> Vec<String> {
    use crate::scene::LayerKind;
    let mut out = vec![];
    let id = &l.id;
    match &l.kind {
        LayerKind::Shape(s) => {
            let n = s.points.len();
            let ok = match s.path {
                PathKind::Rect | PathKind::Ellipse => {
                    if s.size.eval(0.0)[0] <= 0.0 || s.size.eval(0.0)[1] <= 0.0 {
                        out.push(format!("{id}: {} needs a size", s.path.label()));
                    }
                    true
                }
                PathKind::Line | PathKind::Polyline => n >= 2,
                PathKind::Polygon => n >= 3,
                PathKind::QuadBezier => n >= 3 && (n - 1) % 2 == 0,
                PathKind::Cubic => n >= 4 && (n - 1) % 3 == 0,
            };
            if !ok {
                let need = match s.path {
                    PathKind::Polygon => "at least 3 points",
                    PathKind::QuadBezier => "1 + 2k points (start, then control/end pairs)",
                    PathKind::Cubic => "1 + 3k points (start, then control/control/end triples)",
                    _ => "at least 2 points",
                };
                out.push(format!("{id}: {} has {n} points, needs {need}", s.path.label()));
            }
            if s.fill.is_none() && (s.stroke.is_none() || s.stroke_width.is_const(&0.0)) {
                out.push(format!("{id}: shape has neither fill nor stroke, so it draws nothing"));
            }
            if s.trim.keys.iter().any(|k| !(0.0..=1.0).contains(&k.v)) {
                out.push(format!("{id}: trim keys should be within 0..1"));
            }
            if s.trim.is_animated() && s.stroke.is_none() {
                out.push(format!("{id}: trim only affects the stroke, and there is none"));
            }
            if let Some(f) = &s.fill {
                check_fill(id, f, &mut out);
            }
        }
        LayerKind::Solid(s) => {
            if let Some(f) = &s.fill {
                check_fill(id, f, &mut out);
            }
        }
        _ => {}
    }
    if let Some(g) = &l.glow {
        if g.radius <= 0.0 {
            out.push(format!("{id}: glow radius must be > 0"));
        }
    }
    // (an expression's keys are only its base, not what it evaluates to)
    if let Some(xy) = l.transform.scale_xy.as_ref().filter(|xy| !xy.has_expr()) {
        if xy.keys.iter().any(|k| k.v[0] == 0.0 || k.v[1] == 0.0) {
            out.push(format!("{id}: a scale_xy key has a zero axis (the layer vanishes)"));
        }
    }
    out
}
