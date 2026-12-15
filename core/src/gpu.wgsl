// Layer and finish passes for the wgpu backend. The maths mirrors cpu.rs:
// pixel centre -> inverse map (affine, or a homography for 3D-turned layers) -> texture px -> trilinear at an explicit LOD,
// premultiplied "over" blending, then vignette + grain + quantise.

struct Draw {
    m0: vec4<f32>,   // tex px -> out px: a b c
    m1: vec4<f32>,   //                   d e f
    i0: vec4<f32>,   // out px -> tex px: a b c
    i1: vec4<f32>,   //                   d e f
    tex: vec4<f32>,  // tex w, tex h, lod, opacity
    sh: vec4<f32>,   // shadow rgb, shadow alpha
    off: vec4<f32>,  // offset x y (out px), out w, out h
    gr0: vec4<f32>,  // brightness, contrast, saturation, tint amount
    gr1: vec4<f32>,  // tint rgb, 1 when graded
    m2: vec4<f32>,   // tex px -> out px, third (w) row: 0 0 1 when affine
    i2: vec4<f32>,   // out px -> tex px, third (w) row
    px: vec4<f32>,   // 1 when projective (per-pixel LOD), edge shade
    bl: vec4<f32>,   // blend mode (shape::Blend::code), 1 = nearest texel, unused x2
    ed: vec4<f32>,   // edge mode: 0 none, 1 clamp, 2 reflect
    rect: vec4<f32>, // edge content rect x0 y0 x1 y1 (texture px)
};

@group(0) @binding(0) var<uniform> d: Draw;
@group(1) @binding(0) var t_color: texture_2d<f32>;
@group(1) @binding(1) var t_shadow: texture_2d<f32>;
@group(1) @binding(2) var samp: sampler;
@group(1) @binding(3) var t_glow: texture_2d<f32>;
// what's been drawn so far, for the non-normal blend modes
@group(2) @binding(0) var backdrop: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    var corners = array<vec2<f32>, 4>(vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0), vec2(1.0, 1.0));
    let c = vec3(corners[vi] * d.tex.xy, 1.0);
    var p = vec2(dot(d.m0.xyz, c), dot(d.m1.xyz, c)) / dot(d.m2.xyz, c) + d.off.xy;
    if (d.ed.x > 0.5) {
        // clamped or mirrored past its edges: the layer covers the whole output
        p = corners[vi] * d.off.zw;
    }
    return vec4(p.x / d.off.z * 2.0 - 1.0, 1.0 - p.y / d.off.w * 2.0, 0.0, 1.0);
}

// same maths as plan::EdgeDraw::fold
fn fold(p: f32, lo: f32, hi: f32) -> f32 {
    var q = p;
    if (d.ed.x > 1.5) {
        let w = hi - lo;
        var r = (p - lo) - 2.0 * w * floor((p - lo) / (2.0 * w));
        if (r > w) { r = 2.0 * w - r; }
        q = lo + r;
    }
    return clamp(q, lo + 0.5, max(hi - 0.5, lo + 0.5));
}

fn tex_uv(pos: vec2<f32>) -> vec2<f32> {
    let q = vec3(pos - d.off.xy, 1.0);
    var p = vec2(dot(d.i0.xyz, q), dot(d.i1.xyz, q)) / dot(d.i2.xyz, q);
    if (d.ed.x > 0.5) {
        p = vec2(fold(p.x, d.rect.x, d.rect.z), fold(p.y, d.rect.y, d.rect.w));
    }
    return p / d.tex.xy;
}

// False where a 3D-turned layer's inverse map lands behind the eye (only
// reachable when an edge mode stretches the layer over the whole output).
fn in_front(pos: vec2<f32>) -> bool {
    return d.px.x == 0.0 || dot(d.i2.xyz, vec3(pos - d.off.xy, 1.0)) > 1e-9;
}

// Mip level: fixed per draw for affine maps; per pixel for homographies
// (same sums as plan::Homog::lod_at), since texel size varies across the quad.
fn tex_lod(pos: vec2<f32>) -> f32 {
    if (d.px.x == 0.0) {
        return d.tex.z;
    }
    let q = vec3(pos - d.off.xy, 1.0);
    let iw = 1.0 / dot(d.i2.xyz, q);
    let u = dot(d.i0.xyz, q) * iw;
    let v = dot(d.i1.xyz, q) * iw;
    let dx = vec2(d.i0.x - u * d.i2.x, d.i1.x - v * d.i2.x) * iw;
    let dy = vec2(d.i0.y - u * d.i2.y, d.i1.y - v * d.i2.y) * iw;
    let l = max(dot(dx, dx), dot(dy, dy));
    return max(0.5 * log2(max(l, 1e-12)), 0.0);
}

fn layer_color(pos: vec2<f32>) -> vec4<f32> {
    if (!in_front(pos)) {
        return vec4(0.0);
    }
    var s: vec4<f32>;
    if (d.bl.y > 0.5) {
        // nearest texel of the nearest mip (same as cpu::nearest)
        let n = i32(textureNumLevels(t_color)) - 1;
        let l = clamp(i32(round(tex_lod(pos))), 0, n);
        let sz = vec2<i32>(textureDimensions(t_color, l));
        let uv = tex_uv(pos);
        if (any(uv < vec2(0.0)) || any(uv > vec2(1.0))) {
            return vec4(0.0);
        }
        let ij = clamp(vec2<i32>(floor(uv * vec2<f32>(sz))), vec2(0), sz - vec2(1));
        s = textureLoad(t_color, ij, l);
    } else {
        s = textureSampleLevel(t_color, samp, tex_uv(pos), tex_lod(pos));
    }
    if (d.gr1.w > 0.0 && s.a > 0.0) {
        // same maths as scene::grade_rgb, on straight alpha
        var c = (s.rgb / s.a * d.gr0.x - 0.5) * d.gr0.y + 0.5;
        let l = dot(c, vec3(0.2126, 0.7152, 0.0722));
        c = vec3(l) + (c - vec3(l)) * d.gr0.z;
        c = clamp(mix(c, d.gr1.rgb, d.gr0.w), vec3(0.0), vec3(1.0));
        s = vec4(c * s.a, s.a);
    }
    if (d.px.y > 0.0) {
        s = vec4(s.rgb * (1.0 - d.px.y), s.a);
    }
    return s * d.tex.w;
}

@fragment
fn fs_layer(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    return layer_color(pos.xy);
}

@fragment
fn fs_shadow(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let a = min(textureSampleLevel(t_shadow, samp, tex_uv(pos.xy), tex_lod(pos.xy)).r * d.sh.w, 1.0) * d.tex.w;
    return vec4(d.sh.rgb * a, a);
}

@fragment
fn fs_glow(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let a = min(textureSampleLevel(t_glow, samp, tex_uv(pos.xy), tex_lod(pos.xy)).r * d.sh.w, 1.0) * d.tex.w;
    return vec4(d.sh.rgb * a, a);
}

// Non-normal blend modes: read the backdrop and write the blended result
// (no fixed-function blending). Same maths as shape::Blend::apply.
@fragment
fn fs_blend(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let s = layer_color(pos.xy);
    let dst = textureLoad(backdrop, vec2<i32>(pos.xy), 0);
    let sa = s.a;
    let da = dst.a;
    let ra = sa + da * (1.0 - sa);
    let mode = i32(d.bl.x + 0.5);
    var c = s.rgb + dst.rgb * (1.0 - sa);
    if (mode == 1) {
        c = s.rgb * (1.0 - da) + dst.rgb * (1.0 - sa) + s.rgb * dst.rgb;
    } else if (mode == 2) {
        c = min(s.rgb + dst.rgb, vec3(ra));
    } else if (mode == 3) {
        c = s.rgb + dst.rgb - s.rgb * dst.rgb;
    } else if (mode == 4) {
        c = s.rgb + dst.rgb - 2.0 * min(s.rgb * da, dst.rgb * sa);
    } else if (mode == 5) {
        c = max(s.rgb * da, dst.rgb * sa) + s.rgb * (1.0 - da) + dst.rgb * (1.0 - sa);
    } else if (mode == 6) {
        c = min(s.rgb * da, dst.rgb * sa) + s.rgb * (1.0 - da) + dst.rgb * (1.0 - sa);
    } else if (mode == 7) {
        let lo = 2.0 * s.rgb * dst.rgb;
        let hi = vec3(sa * da) - 2.0 * (vec3(da) - dst.rgb) * (vec3(sa) - s.rgb);
        c = select(hi, lo, 2.0 * dst.rgb <= vec3(da)) + s.rgb * (1.0 - da) + dst.rgb * (1.0 - sa);
    }
    return vec4(c, ra);
}

// ---------------------------------------------------------------- finish

struct Fin {
    size: vec4<f32>,  // out w, out h, res, grain
    g: vec4<f32>,     // grain field w, h, vignette, 1 = premultiplied output (comps)
    seed: vec4<u32>,
};
@group(0) @binding(0) var<uniform> f: Fin;
@group(0) @binding(1) var accum: texture_2d<f32>;

fn pcg(v: u32) -> u32 {
    let state = v * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}
fn hash2(x: u32, y: u32, s: u32) -> u32 { return pcg(x ^ pcg(y ^ pcg(s))); }
fn unit(h: u32) -> f32 { return f32(h >> 8u) * (1.0 / 16777216.0); }
fn gauss(x: u32, y: u32, s: u32) -> f32 {
    let h0 = hash2(x, y, s);
    let h1 = pcg(h0);
    let h2 = pcg(h1);
    let h3 = pcg(h2);
    return (unit(h0) + unit(h1) + unit(h2) + unit(h3) - 2.0) * 1.7320508;
}

@vertex
fn vs_full(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let x = f32((vi << 1u) & 2u) * 2.0 - 1.0;
    let y = f32(vi & 2u) * 2.0 - 1.0;
    return vec4(x, y, 0.0, 1.0);
}

@fragment
fn fs_finish(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let s = textureLoad(accum, vec2<i32>(pos.xy), 0);
    var c = vec3(0.0);
    if (s.a > 0.0) { c = s.rgb / s.a; }
    if (f.g.z != 0.0) {
        let xx = pos.x / f.size.x * 2.0 - 1.0;
        let yy = pos.y / f.size.y * 2.0 - 1.0;
        c *= 1.0 - f.g.z * (xx * xx * 0.6 + yy * yy * 0.5);
    }
    if (f.size.w != 0.0) {
        let gx = clamp(pos.x / f.size.z * 0.5 - 0.5, 0.0, f.g.x - 1.0);
        let gy = clamp(pos.y / f.size.z * 0.5 - 0.5, 0.0, f.g.y - 1.0);
        let x0 = floor(gx);
        let y0 = floor(gy);
        let fx = gx - x0;
        let fy = gy - y0;
        let xi = u32(x0);
        let yi = u32(y0);
        let sd = f.seed.x;
        let g00 = gauss(xi, yi, sd) * 14.0;
        let g10 = gauss(xi + 1u, yi, sd) * 14.0;
        let g01 = gauss(xi, yi + 1u, sd) * 14.0;
        let g11 = gauss(xi + 1u, yi + 1u, sd) * 14.0;
        let top = g00 + (g10 - g00) * fx;
        let bot = g01 + (g11 - g01) * fx;
        c += (top + (bot - top) * fy) * f.size.w / 255.0;
    }
    let a = clamp(s.a, 0.0, 1.0);
    if (f.g.w > 0.5) {
        return vec4(clamp(c, vec3(0.0), vec3(1.0)) * a, a);
    }
    return vec4(clamp(c, vec3(0.0), vec3(1.0)), a);
}
