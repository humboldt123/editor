//! ffmpeg's `loudnorm` filter in its one-pass dynamic mode (no measured_*
//! values, so `linear` can't apply), ported line for line from
//! libavfilter/af_loudnorm.c and the parts of libavfilter/ebur128.c it uses.
//! The talking-head pipelines ran `loudnorm=I=-14:TP=-1.5` on the voice: it
//! rides the gain from the 3 s short-term loudness (smoothed by a 21-tap
//! Gaussian over 100 ms steps, about 2.8 s ahead of the output) and keeps
//! peaks under TP with a look-ahead limiter. ffmpeg resamples to 192 kHz for
//! it (so the limiter sees inter-sample peaks); `process` does the same with
//! a Kaiser-windowed sinc like swresample's default, and back to 48 kHz.

use rayon::prelude::*;
use std::f64::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Params {
    /// Integrated loudness target, LUFS.
    pub i: f64,
    /// Loudness range target, LU (only the ±LRA/2 clamp on the short-term deviation).
    pub lra: f64,
    /// True-peak ceiling, dBTP.
    pub tp: f64,
}

/// Normalize `chans` (1 or 2 channels at `sr`, equal lengths) in place as
/// ffmpeg's loudnorm would, at 4x `sr` (192 kHz for 48 kHz input).
pub fn process(chans: &mut [Vec<f64>], sr: f64, p: Params) {
    let n = chans.first().map_or(0, |c| c.len());
    let ch = chans.len();
    if n == 0 || ch == 0 {
        return;
    }
    let up: Vec<Vec<f64>> = chans.par_iter().map(|c| upsample4(c)).collect();
    let mut inter = vec![0.0; n * 4 * ch];
    for (c, u) in up.iter().enumerate() {
        for (i, v) in u.iter().enumerate() {
            inter[i * ch + c] = *v;
        }
    }
    drop(up);
    let out = run(&inter, ch, (sr * 4.0) as u32, p);
    drop(inter);
    let outs: Vec<Vec<f64>> = (0..ch)
        .into_par_iter()
        .map(|c| {
            let x: Vec<f64> = out.iter().skip(c).step_by(ch).copied().collect();
            downsample4(&x, n)
        })
        .collect();
    for (c, o) in outs.into_iter().enumerate() {
        chans[c] = o;
    }
}

// ---------------------------------------------------------------- resampling

fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    for k in 1..60 {
        term *= (x / 2.0) * (x / 2.0) / (k as f64 * k as f64);
        sum += term;
        if term < 1e-14 * sum {
            break;
        }
    }
    sum
}

/// swresample's default kernel: sinc at `factor` of the input Nyquist, Kaiser β 9 over `taps` input samples.
fn kernel(t: f64, factor: f64, taps: f64) -> f64 {
    let half = taps / 2.0;
    if t.abs() >= half {
        return 0.0;
    }
    let x = PI * t * factor;
    let s = if x.abs() < 1e-12 { factor } else { x.sin() / x * factor };
    let w = t / half;
    s * bessel_i0(9.0 * (1.0 - w * w).max(0.0).sqrt()) / bessel_i0(9.0)
}

/// 4x up: each output sample from the 34 input samples around it (filter_size 32 / cutoff 0.97).
fn upsample4(x: &[f64]) -> Vec<f64> {
    let n = x.len();
    let taps = (32.0f64 / 0.97).ceil();
    let reach = (taps / 2.0).ceil() as i64;
    let phases: Vec<Vec<(i64, f64)>> = (0..4)
        .map(|p| {
            let frac = p as f64 / 4.0;
            let mut w: Vec<(i64, f64)> = (-reach..=reach).map(|j| (j, kernel(frac - j as f64, 0.97, taps))).filter(|(_, v)| *v != 0.0).collect();
            let s: f64 = w.iter().map(|(_, v)| v).sum();
            w.iter_mut().for_each(|(_, v)| *v /= s);
            w
        })
        .collect();
    let mut y = vec![0.0; n * 4];
    y.par_chunks_mut(4 * 4096).enumerate().for_each(|(ci, chunk)| {
        for (o, v) in chunk.iter_mut().enumerate() {
            let m = ci * 4 * 4096 + o;
            let (k, p) = ((m / 4) as i64, m % 4);
            let mut acc = 0.0;
            for &(j, w) in &phases[p] {
                let i = k + j;
                if i >= 0 && (i as usize) < n {
                    acc += x[i as usize] * w;
                }
            }
            *v = acc;
        }
    });
    y
}

/// 4x down to `n` samples: low-pass at 0.97 of the output Nyquist (132 input taps), every 4th sample.
fn downsample4(x: &[f64], n: usize) -> Vec<f64> {
    let factor = 0.25 * 0.97;
    let taps = (32.0f64 / factor).ceil();
    let reach = (taps / 2.0).ceil() as i64;
    let mut w: Vec<(i64, f64)> = (-reach..=reach).map(|j| (j, kernel(j as f64, factor, taps))).filter(|(_, v)| *v != 0.0).collect();
    let s: f64 = w.iter().map(|(_, v)| v).sum();
    w.iter_mut().for_each(|(_, v)| *v /= s);
    let len = x.len() as i64;
    (0..n)
        .into_par_iter()
        .map(|o| {
            let c = o as i64 * 4;
            let mut acc = 0.0;
            for &(j, wv) in &w {
                let i = c + j;
                if i >= 0 && i < len {
                    acc += x[i as usize] * wv;
                }
            }
            acc
        })
        .collect()
}

// ---------------------------------------------------------------- ebur128

/// The parts of ffmpeg's ebur128 that loudnorm reads: K-weighting, the
/// 400 ms gating-block histogram (integrated loudness and the relative gate),
/// the 3 s short-term window and the sample peak. Channels are left/right
/// (weight 1); one channel is mono, as ffmpeg counts it without dual_mono.
struct Ebur128 {
    ch: usize,
    b: [f64; 5],
    a: [f64; 5],
    v: Vec<[f64; 5]>,
    /// K-weighted samples, interleaved ring of `frames` frames.
    audio: Vec<f64>,
    frames: usize,
    index: usize,
    needed: usize,
    in_100ms: usize,
    hist: Vec<u64>,
    peak: Vec<f64>,
}

struct Hist {
    energies: Vec<f64>,
    bounds: Vec<f64>,
}
fn hist_tables() -> &'static Hist {
    static H: std::sync::OnceLock<Hist> = std::sync::OnceLock::new();
    H.get_or_init(|| {
        let mut bounds = vec![10f64.powf((-70.0 + 0.691) / 10.0)];
        let energies = (0..1000).map(|i| 10f64.powf((i as f64 / 10.0 - 69.95 + 0.691) / 10.0)).collect();
        bounds.extend((1..1001).map(|i| 10f64.powf((i as f64 / 10.0 - 70.0 + 0.691) / 10.0)));
        Hist { energies, bounds }
    })
}
fn hist_index(e: f64) -> usize {
    let b = &hist_tables().bounds;
    let (mut lo, mut hi) = (0usize, 1000usize);
    loop {
        let mid = (lo + hi) / 2;
        if e >= b[mid] {
            lo = mid;
        } else {
            hi = mid;
        }
        if hi - lo == 1 {
            return lo;
        }
    }
}
fn energy_to_loudness(e: f64) -> f64 {
    10.0 * e.log10() - 0.691
}

impl Ebur128 {
    fn new(ch: usize, sr: u32) -> Ebur128 {
        let srf = sr as f64;
        let (f0, g, q) = (1681.974450955533, 3.999843853973347, 0.7071752369554196);
        let k = (PI * f0 / srf).tan();
        let vh = 10f64.powf(g / 20.0);
        let vb = vh.powf(0.4996667741545416);
        let a0 = 1.0 + k / q + k * k;
        let pb = [(vh + vb * k / q + k * k) / a0, 2.0 * (k * k - vh) / a0, (vh - vb * k / q + k * k) / a0];
        let pa = [1.0, 2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0];
        let (f0, q) = (38.13547087602444, 0.5003270373238773);
        let k = (PI * f0 / srf).tan();
        let rb = [1.0, -2.0, 1.0];
        let ra = [1.0, 2.0 * (k * k - 1.0) / (1.0 + k / q + k * k), (1.0 - k / q + k * k) / (1.0 + k / q + k * k)];
        let b = [pb[0] * rb[0], pb[0] * rb[1] + pb[1] * rb[0], pb[0] * rb[2] + pb[1] * rb[1] + pb[2] * rb[0], pb[1] * rb[2] + pb[2] * rb[1], pb[2] * rb[2]];
        let a = [pa[0] * ra[0], pa[0] * ra[1] + pa[1] * ra[0], pa[0] * ra[2] + pa[1] * ra[1] + pa[2] * ra[0], pa[1] * ra[2] + pa[2] * ra[1], pa[2] * ra[2]];
        let in_100ms = (sr as usize + 5) / 10;
        let mut frames = sr as usize * 3000 / 1000;
        if !frames.is_multiple_of(in_100ms) {
            frames += in_100ms - frames % in_100ms;
        }
        Ebur128 { ch, b, a, v: vec![[0.0; 5]; ch], audio: vec![0.0; frames * ch], frames, index: 0, needed: in_100ms * 4, in_100ms, hist: vec![0; 1000], peak: vec![0.0; ch] }
    }

    fn filter(&mut self, src: &[f64], frames: usize) {
        let ch = self.ch;
        for c in 0..ch {
            let mut m = 0.0f64;
            for i in 0..frames {
                let v = src[i * ch + c];
                if v > m {
                    m = v;
                } else if -v > m {
                    m = -v;
                }
            }
            if m > self.peak[c] {
                self.peak[c] = m;
            }
        }
        let (b, a) = (self.b, self.a);
        for c in 0..ch {
            let v = &mut self.v[c];
            for i in 0..frames {
                v[0] = src[i * ch + c] - a[1] * v[1] - a[2] * v[2] - a[3] * v[3] - a[4] * v[4];
                self.audio[self.index + i * ch + c] = b[0] * v[0] + b[1] * v[1] + b[2] * v[2] + b[3] * v[3] + b[4] * v[4];
                v[4] = v[3];
                v[3] = v[2];
                v[2] = v[1];
                v[1] = v[0];
            }
            for x in v.iter_mut().skip(1) {
                if x.abs() < f64::MIN_POSITIVE {
                    *x = 0.0;
                }
            }
        }
    }

    /// Mean square over the last `fpb` frames, summed over channels.
    fn block(&self, fpb: usize) -> f64 {
        let ch = self.ch;
        let mut sum = 0.0;
        for c in 0..ch {
            let mut cs = 0.0;
            let idx = self.index / ch;
            if self.index < fpb * ch {
                for i in 0..idx {
                    let v = self.audio[i * ch + c];
                    cs += v * v;
                }
                for i in self.frames - (fpb - idx)..self.frames {
                    let v = self.audio[i * ch + c];
                    cs += v * v;
                }
            } else {
                for i in idx - fpb..idx {
                    let v = self.audio[i * ch + c];
                    cs += v * v;
                }
            }
            sum += cs;
        }
        sum / fpb as f64
    }

    fn add(&mut self, src: &[f64], mut frames: usize) {
        let mut at = 0;
        while frames > 0 {
            if frames >= self.needed {
                let k = self.needed;
                self.filter(&src[at * self.ch..], k);
                at += k;
                frames -= k;
                self.index += k * self.ch;
                let e = self.block(self.in_100ms * 4);
                if e >= hist_tables().bounds[0] {
                    self.hist[hist_index(e)] += 1;
                }
                self.needed = self.in_100ms;
                if self.index == self.frames * self.ch {
                    self.index = 0;
                }
            } else {
                self.filter(&src[at * self.ch..], frames);
                self.index += frames * self.ch;
                self.needed -= frames;
                frames = 0;
            }
        }
    }

    fn shortterm(&self) -> f64 {
        let e = self.block(self.in_100ms * 30);
        if e <= 0.0 {
            f64::NEG_INFINITY
        } else {
            energy_to_loudness(e)
        }
    }

    /// (mean energy of the gated blocks × −10 dB, number of blocks)
    fn rel_threshold_energy(&self) -> (f64, u64) {
        let h = hist_tables();
        let (mut r, mut cnt) = (0.0, 0u64);
        for j in 0..1000 {
            r += self.hist[j] as f64 * h.energies[j];
            cnt += self.hist[j];
        }
        if cnt != 0 {
            r /= cnt as f64;
            r *= 10f64.powf(-10.0 / 10.0);
        }
        (r, cnt)
    }

    fn relative_threshold(&self) -> f64 {
        let (r, cnt) = self.rel_threshold_energy();
        if cnt == 0 {
            -70.0
        } else {
            energy_to_loudness(r)
        }
    }

    fn global(&self) -> f64 {
        let h = hist_tables();
        let (rel, cnt) = self.rel_threshold_energy();
        if cnt == 0 {
            return f64::NEG_INFINITY;
        }
        let start = if rel < h.bounds[0] {
            0
        } else {
            let s = hist_index(rel);
            if rel > h.energies[s] {
                s + 1
            } else {
                s
            }
        };
        let (mut g, mut c) = (0.0, 0u64);
        for j in start..1000 {
            g += self.hist[j] as f64 * h.energies[j];
            c += self.hist[j];
        }
        if c == 0 {
            return f64::NEG_INFINITY;
        }
        energy_to_loudness(g / c as f64)
    }
}

// ---------------------------------------------------------------- loudnorm

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FrameType {
    First,
    Inner,
    Final,
    Linear,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Lim {
    Out,
    Attack,
    Sustain,
    Release,
}

fn frame_size(sr: u32, ms: u32) -> usize {
    let f = (sr as f64 * (ms as f64 / 1000.0)).round() as usize;
    f + (f % 2)
}

struct Ln {
    ch: usize,
    sr: u32,
    target_i: f64,
    target_lra: f64,
    target_tp: f64,
    measured_i: f64,
    measured_thresh: f64,
    offset: f64,
    buf: Vec<f64>,
    buf_index: usize,
    prev_buf_index: usize,
    delta: [f64; 30],
    weights: [f64; 21],
    prev_delta: f64,
    index: usize,
    gain_reduction: [f64; 2],
    limiter_buf: Vec<f64>,
    prev_smp: Vec<f64>,
    limiter_buf_index: usize,
    limiter_state: Lim,
    peak_index: usize,
    env_index: usize,
    env_cnt: i64,
    attack_length: i64,
    release_length: i64,
    frame_type: FrameType,
    above_threshold: bool,
    prev_nb_samples: usize,
    r128_in: Ebur128,
    r128_out: Ebur128,
}

impl Ln {
    fn new(ch: usize, sr: u32, p: Params) -> Ln {
        let mut weights = [0.0; 21];
        let sigma = 3.5f64;
        let c1 = 1.0 / (sigma * (2.0 * PI).sqrt());
        let c2 = 2.0 * sigma.powi(2);
        let mut total = 0.0;
        for (i, w) in weights.iter_mut().enumerate() {
            let x = i as f64 - 10.0;
            *w = c1 * (-(x.powi(2) / c2)).exp();
            total += *w;
        }
        weights.iter_mut().for_each(|w| *w /= total);
        Ln {
            ch,
            sr,
            target_i: p.i,
            target_lra: p.lra,
            target_tp: 10f64.powf(p.tp / 20.0),
            measured_i: 0.0,
            measured_thresh: -70.0,
            offset: 1.0,
            buf: vec![0.0; frame_size(sr, 3000) * ch],
            buf_index: 0,
            prev_buf_index: 0,
            delta: [0.0; 30],
            weights,
            prev_delta: 0.0,
            index: 1,
            gain_reduction: [0.0; 2],
            limiter_buf: vec![0.0; frame_size(sr, 210) * ch],
            prev_smp: vec![0.0; ch],
            limiter_buf_index: 0,
            limiter_state: Lim::Out,
            peak_index: 0,
            env_index: 0,
            env_cnt: 0,
            attack_length: frame_size(sr, 10) as i64,
            release_length: frame_size(sr, 100) as i64,
            frame_type: FrameType::First,
            above_threshold: false,
            prev_nb_samples: 0,
            r128_in: Ebur128::new(ch, sr),
            r128_out: Ebur128::new(ch, sr),
        }
    }

    fn gaussian(&self, index: usize) -> f64 {
        let index = if index as i64 - 10 > 0 { index - 10 } else { index + 20 };
        let mut r = 0.0;
        for i in 0..21 {
            let k = if index + i < 30 { index + i } else { index + i - 30 };
            r += self.delta[k] * self.weights[i];
        }
        r
    }

    fn lb(&self, i: usize) -> f64 {
        let size = self.limiter_buf.len();
        self.limiter_buf[if i < size { i } else { i - size }]
    }

    fn detect_peak(&mut self, offset: i64, nb: i64) -> Option<(i64, f64)> {
        let ch = self.ch;
        let size = self.limiter_buf.len() as i64;
        let ceiling = self.target_tp;
        let mut index = self.limiter_buf_index as i64 + offset * ch as i64 + 1920 * ch as i64;
        if index >= size {
            index -= size;
        }
        if self.frame_type == FrameType::First {
            for c in 0..ch {
                self.prev_smp[c] = self.limiter_buf[(index + c as i64 - ch as i64) as usize].abs();
            }
        }
        for n in 0..nb.max(0) {
            for c in 0..ch {
                let i = index as usize;
                let this = self.lb(i + c).abs();
                let next = self.lb(i + c + ch).abs();
                if self.prev_smp[c] <= this && next <= this && this > ceiling && n > 0 {
                    let mut detected = true;
                    for k in 2..12 {
                        if self.lb(i + c + k * ch).abs() > this {
                            detected = false;
                            break;
                        }
                    }
                    if !detected {
                        continue;
                    }
                    let mut max_peak = 0.0;
                    for c2 in 0..ch {
                        let v = self.limiter_buf[i + c2].abs();
                        if c2 == 0 || v > max_peak {
                            max_peak = v;
                        }
                        self.prev_smp[c2] = self.lb(i + c2).abs();
                    }
                    self.peak_index = i;
                    return Some((n, max_peak));
                }
                self.prev_smp[c] = this;
            }
            index += ch as i64;
            if index >= size {
                index -= size;
            }
        }
        None
    }

    fn env_step(&mut self) {
        self.env_index += self.ch;
        if self.env_index >= self.limiter_buf.len() {
            self.env_index -= self.limiter_buf.len();
        }
    }

    fn true_peak_limiter(&mut self, out: &mut [f64], nb: usize) {
        let ch = self.ch;
        let size = self.limiter_buf.len();
        let ceiling = self.target_tp;
        let mut index = self.limiter_buf_index;
        let nbi = nb as i64;
        let mut smp_cnt: i64 = 0;

        if self.frame_type == FrameType::First {
            let mut max = 0.0f64;
            for n in 0..1920 {
                for c in 0..ch {
                    max = max.max(self.limiter_buf[n * ch + c].abs());
                }
            }
            if max > ceiling {
                self.gain_reduction[1] = ceiling / max;
                self.limiter_state = Lim::Sustain;
                for v in self.limiter_buf[..1920 * ch].iter_mut() {
                    *v *= self.gain_reduction[1];
                }
            }
        }

        loop {
            match self.limiter_state {
                Lim::Out => match self.detect_peak(smp_cnt, nbi - smp_cnt) {
                    Some((pd, pv)) => {
                        self.env_cnt = 0;
                        smp_cnt += pd - self.attack_length;
                        self.gain_reduction = [1.0, ceiling / pv];
                        self.limiter_state = Lim::Attack;
                        let mut e = self.peak_index as i64 - self.attack_length * ch as i64;
                        if e < 0 {
                            e += size as i64;
                        }
                        e += self.env_cnt * ch as i64;
                        if e > size as i64 {
                            e -= size as i64;
                        }
                        self.env_index = e as usize;
                    }
                    None => smp_cnt = nbi,
                },
                Lim::Attack => {
                    while self.env_cnt < self.attack_length {
                        let env = self.gain_reduction[0] - (self.env_cnt as f64 / (self.attack_length - 1) as f64 * (self.gain_reduction[0] - self.gain_reduction[1]));
                        for c in 0..ch {
                            self.limiter_buf[self.env_index + c] *= env;
                        }
                        self.env_step();
                        smp_cnt += 1;
                        if smp_cnt >= nbi {
                            self.env_cnt += 1;
                            break;
                        }
                        self.env_cnt += 1;
                    }
                    if smp_cnt < nbi {
                        self.env_cnt = 0;
                        self.attack_length = 1920;
                        self.limiter_state = Lim::Sustain;
                    }
                }
                Lim::Sustain => match self.detect_peak(smp_cnt, nbi) {
                    None => {
                        self.limiter_state = Lim::Release;
                        self.gain_reduction = [self.gain_reduction[1], 1.0];
                        self.env_cnt = 0;
                    }
                    Some((pd, pv)) => {
                        let gr = ceiling / pv;
                        if gr < self.gain_reduction[1] {
                            self.limiter_state = Lim::Attack;
                            self.attack_length = pd.max(2);
                            self.gain_reduction = [self.gain_reduction[1], gr];
                            self.env_cnt = 0;
                        } else {
                            self.env_cnt = 0;
                            while self.env_cnt < pd {
                                for c in 0..ch {
                                    self.limiter_buf[self.env_index + c] *= self.gain_reduction[1];
                                }
                                self.env_step();
                                smp_cnt += 1;
                                if smp_cnt >= nbi {
                                    self.env_cnt += 1;
                                    break;
                                }
                                self.env_cnt += 1;
                            }
                        }
                    }
                },
                Lim::Release => {
                    while self.env_cnt < self.release_length {
                        let env = self.gain_reduction[0] + (self.env_cnt as f64 / (self.release_length - 1) as f64) * (self.gain_reduction[1] - self.gain_reduction[0]);
                        for c in 0..ch {
                            self.limiter_buf[self.env_index + c] *= env;
                        }
                        self.env_step();
                        smp_cnt += 1;
                        if smp_cnt >= nbi {
                            self.env_cnt += 1;
                            break;
                        }
                        self.env_cnt += 1;
                    }
                    if smp_cnt < nbi {
                        self.env_cnt = 0;
                        self.limiter_state = Lim::Out;
                    }
                }
            }
            if smp_cnt >= nbi {
                break;
            }
        }

        for n in 0..nb {
            for c in 0..ch {
                let mut v = self.limiter_buf[index + c];
                if v.abs() > ceiling {
                    v = ceiling * if v < 0.0 { -1.0 } else { 1.0 };
                }
                out[n * ch + c] = v;
            }
            index += ch;
            if index >= size {
                index -= size;
            }
        }
    }

    /// filter_frame: `frame` (interleaved, `nb` samples) in, the output samples appended to `out`.
    fn filter_frame(&mut self, frame: &[f64], nb: usize, out: &mut Vec<f64>) {
        let ch = self.ch;
        let lsize = self.limiter_buf.len();
        let bsize = self.buf.len();
        self.r128_in.add(frame, nb);

        if self.frame_type == FrameType::First && nb < frame_size(self.sr, 3000) {
            let global = self.r128_in.global();
            let tp = self.r128_in.peak.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let offset = 10f64.powf((self.target_i - global) / 20.0);
            let offset_tp = tp * offset;
            self.offset = if offset_tp < self.target_tp { offset } else { self.target_tp / tp };
            self.frame_type = FrameType::Linear;
        }

        match self.frame_type {
            FrameType::First => {
                self.buf[..nb * ch].copy_from_slice(&frame[..nb * ch]);
                self.buf_index = nb * ch;
                let shortterm = self.r128_in.shortterm();
                let env_shortterm = if shortterm < self.measured_thresh {
                    self.above_threshold = false;
                    if shortterm <= -70.0 {
                        0.0
                    } else {
                        self.target_i - self.measured_i
                    }
                } else {
                    self.above_threshold = true;
                    if shortterm <= -70.0 {
                        0.0
                    } else {
                        self.target_i - shortterm
                    }
                };
                self.delta = [10f64.powf(env_shortterm / 20.0); 30];
                self.prev_delta = self.delta[self.index];
                self.buf_index = 0;
                self.limiter_buf_index = 0;
                for _ in 0..lsize / ch {
                    for c in 0..ch {
                        self.limiter_buf[self.limiter_buf_index + c] = self.buf[self.buf_index + c] * self.delta[self.index] * self.offset;
                    }
                    self.limiter_buf_index += ch;
                    if self.limiter_buf_index >= lsize {
                        self.limiter_buf_index -= lsize;
                    }
                    self.buf_index += ch;
                }
                let sub = frame_size(self.sr, 100);
                let mut dst = vec![0.0; sub * ch];
                self.true_peak_limiter(&mut dst, sub);
                self.r128_out.add(&dst, sub);
                out.extend_from_slice(&dst);
                self.frame_type = FrameType::Inner;
            }
            FrameType::Inner => {
                let gain = self.gaussian(if self.index + 10 < 30 { self.index + 10 } else { self.index + 10 - 30 });
                let gain_next = self.gaussian(if self.index + 11 < 30 { self.index + 11 } else { self.index + 11 - 30 });
                for n in 0..nb {
                    for c in 0..ch {
                        self.buf[self.prev_buf_index + c] = frame[n * ch + c];
                        self.limiter_buf[self.limiter_buf_index + c] = self.buf[self.buf_index + c] * (gain + ((n as f64 / nb as f64) * (gain_next - gain))) * self.offset;
                    }
                    self.limiter_buf_index += ch;
                    if self.limiter_buf_index >= lsize {
                        self.limiter_buf_index -= lsize;
                    }
                    self.prev_buf_index += ch;
                    if self.prev_buf_index >= bsize {
                        self.prev_buf_index -= bsize;
                    }
                    self.buf_index += ch;
                    if self.buf_index >= bsize {
                        self.buf_index -= bsize;
                    }
                }
                let sub = (frame_size(self.sr, 100) - nb) * ch;
                self.limiter_buf_index = if self.limiter_buf_index + sub < lsize { self.limiter_buf_index + sub } else { self.limiter_buf_index + sub - lsize };
                let mut dst = vec![0.0; nb * ch];
                self.true_peak_limiter(&mut dst, nb);
                self.r128_out.add(&dst, nb);
                out.extend_from_slice(&dst);

                let global = self.r128_in.global();
                let shortterm = self.r128_in.shortterm();
                let relative_threshold = self.r128_in.relative_threshold();
                if !self.above_threshold {
                    if shortterm > self.measured_thresh {
                        self.prev_delta *= 1.0058;
                    }
                    if self.r128_out.shortterm() >= self.target_i {
                        self.above_threshold = true;
                    }
                }
                if shortterm < relative_threshold || shortterm <= -70.0 || !self.above_threshold {
                    self.delta[self.index] = self.prev_delta;
                } else {
                    let d = shortterm - global;
                    let env_global = if d.abs() < self.target_lra / 2.0 { d } else { (self.target_lra / 2.0) * if d < 0.0 { -1.0 } else { 1.0 } };
                    let env_shortterm = self.target_i - shortterm;
                    self.delta[self.index] = 10f64.powf((env_global + env_shortterm) / 20.0);
                }
                self.prev_delta = self.delta[self.index];
                self.index += 1;
                if self.index >= 30 {
                    self.index -= 30;
                }
                self.prev_nb_samples = nb;
            }
            FrameType::Final => {
                let gain = self.gaussian(if self.index + 10 < 30 { self.index + 10 } else { self.index + 10 - 30 });
                self.limiter_buf_index = 0;
                let mut src_index = 0;
                for _ in 0..lsize / ch {
                    for c in 0..ch {
                        self.limiter_buf[self.limiter_buf_index + c] = frame.get(src_index + c).copied().unwrap_or(0.0) * gain * self.offset;
                    }
                    src_index += ch;
                    self.limiter_buf_index += ch;
                    if self.limiter_buf_index >= lsize {
                        self.limiter_buf_index -= lsize;
                    }
                }
                let sub = frame_size(self.sr, 100);
                let mut dst = vec![0.0; nb * ch];
                for i in 0..nb / sub {
                    self.true_peak_limiter(&mut dst[i * sub * ch..(i + 1) * sub * ch], sub);
                    for _ in 0..sub {
                        for c in 0..ch {
                            self.limiter_buf[self.limiter_buf_index + c] = if src_index < nb * ch { frame[src_index + c] * gain * self.offset } else { 0.0 };
                        }
                        if src_index < nb * ch {
                            src_index += ch;
                        }
                        self.limiter_buf_index += ch;
                        if self.limiter_buf_index >= lsize {
                            self.limiter_buf_index -= lsize;
                        }
                    }
                }
                self.r128_out.add(&dst, nb);
                out.extend_from_slice(&dst);
            }
            FrameType::Linear => {
                let off = self.offset;
                let dst: Vec<f64> = frame[..nb * ch].iter().map(|v| v * off).collect();
                self.r128_out.add(&dst, nb);
                out.extend_from_slice(&dst);
            }
        }
    }

    fn flush(&mut self, out: &mut Vec<f64>) {
        if self.frame_type != FrameType::Inner {
            return;
        }
        let ch = self.ch;
        let bsize = self.buf.len();
        let sub = frame_size(self.sr, 100);
        let nb = (bsize / ch - self.prev_nb_samples) - (sub - self.prev_nb_samples);
        let off = ((self.limiter_buf.len() / ch - self.prev_nb_samples) - (sub - self.prev_nb_samples)) * ch;
        self.buf_index = if (self.buf_index as i64 - off as i64) < 0 { self.buf_index + bsize - off } else { self.buf_index - off };
        let mut frame = vec![0.0; nb * ch];
        for n in 0..nb {
            for c in 0..ch {
                frame[n * ch + c] = self.buf[self.buf_index + c];
            }
            self.buf_index += ch;
            if self.buf_index >= bsize {
                self.buf_index -= bsize;
            }
        }
        self.frame_type = FrameType::Final;
        self.filter_frame(&frame, nb, out);
    }
}

/// loudnorm over interleaved `x` (`ch` channels at `sr`): 3 s first, then
/// 100 ms frames (the last one short), then the flush, as ffmpeg feeds it.
fn run(x: &[f64], ch: usize, sr: u32, p: Params) -> Vec<f64> {
    let mut ln = Ln::new(ch, sr, p);
    let total = x.len() / ch;
    let mut out = Vec::with_capacity(x.len());
    let mut pos = 0;
    while pos < total {
        let want = if ln.frame_type == FrameType::First { frame_size(sr, 3000) } else if ln.frame_type == FrameType::Linear { total - pos } else { frame_size(sr, 100) };
        let nb = want.min(total - pos);
        ln.filter_frame(&x[pos * ch..(pos + nb) * ch], nb, &mut out);
        pos += nb;
    }
    ln.flush(&mut out);
    out.truncate(x.len());
    out.resize(x.len(), 0.0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(secs: f64, amp: impl Fn(f64) -> f64) -> Vec<f64> {
        (0..(secs * 48000.0) as usize).map(|i| amp(i as f64 / 48000.0) * (2.0 * PI * 440.0 * i as f64 / 48000.0).sin()).collect()
    }

    #[test]
    fn resampling_round_trips() {
        let x = tone(0.5, |_| 0.5);
        let y = downsample4(&upsample4(&x), x.len());
        let err = x[2000..20000].iter().zip(&y[2000..20000]).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max);
        assert!(err < 1e-3, "{err}");
    }

    /// Against ffmpeg itself (skipped without it): 20 s of noise bursts whose
    /// level wanders over 24 dB, loudnorm I=-16 TP=-1.5; 1 s levels within 0.3 dB.
    #[test]
    fn matches_ffmpeg_loudnorm() {
        use std::io::Write;
        let sr = 48000usize;
        let mut seed = 12345u64;
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
        };
        let x: Vec<f64> = (0..20 * sr)
            .map(|i| {
                let t = i as f64 / sr as f64;
                let level = 10f64.powf((-30.0 + 12.0 * (t * 0.7).sin() + 6.0 * (t * 2.3).cos()) / 20.0);
                let gate = if (t * 3.0).fract() < 0.7 { 1.0 } else { 0.05 };
                level * gate * rnd()
            })
            .collect();
        let dir = std::env::temp_dir().join(format!("cutout_ln_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let inp = dir.join("in.f64");
        let mut f = std::fs::File::create(&inp).unwrap();
        for v in &x {
            f.write_all(&v.to_le_bytes()).unwrap();
        }
        drop(f);
        let out = std::process::Command::new("ffmpeg")
            .args(["-nostdin", "-v", "error", "-f", "f64le", "-ar", "48000", "-ac", "1", "-i"])
            .arg(&inp)
            .args(["-af", "loudnorm=I=-16:TP=-1.5:LRA=7", "-f", "f64le", "-ar", "48000", "-"])
            .output();
        let _ = std::fs::remove_dir_all(&dir);
        let Ok(out) = out else { return };
        if !out.status.success() {
            return;
        }
        let want: Vec<f64> = out.stdout.chunks_exact(8).map(|b| f64::from_le_bytes(b.try_into().unwrap())).collect();
        let mut ch = vec![x];
        process(&mut ch, 48000.0, Params { i: -16.0, lra: 7.0, tp: -1.5 });
        let got = &ch[0];
        assert!((want.len() as i64 - got.len() as i64).abs() < 10, "{} vs {}", want.len(), got.len());
        let level = |y: &[f64], k: usize| 10.0 * (y[k * sr..(k + 1) * sr].iter().map(|v| v * v).sum::<f64>() / sr as f64).log10();
        let worst = (0..19).map(|k| level(got, k) - level(&want, k)).fold(0.0f64, |m, d| if d.abs() > m.abs() { d } else { m });
        eprintln!("loudnorm vs ffmpeg: worst 1 s level difference {worst:+.3} dB");
        assert!(worst.abs() < 0.3, "{worst:+.2} dB");
    }

    #[test]
    fn levels_a_quiet_tone_and_rides_a_step() {
        // 6 s at -30 dBFS then 6 s at -10 dBFS: both end up near the target, the limiter holds TP
        let x = tone(12.0, |t| if t < 6.0 { 0.0316 } else { 0.316 });
        let mut ch = vec![x];
        process(&mut ch, 48000.0, Params { i: -16.0, lra: 7.0, tp: -1.5 });
        let y = &ch[0];
        let lufs = |a: usize, b: usize| {
            let s: Vec<f64> = y[a..b].to_vec();
            -0.691 + 10.0 * (s.iter().map(|v| v * v).sum::<f64>() / s.len() as f64).log10()
        };
        // a mono 440 Hz sine reads close to its plain mean-square level
        let early = lufs(48000, 3 * 48000);
        let late = lufs(10 * 48000, 12 * 48000);
        assert!((early + 16.0).abs() < 3.0 && (late + 16.0).abs() < 3.0, "{early} {late}");
        let peak = y.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        assert!(peak <= 10f64.powf(-1.5 / 20.0) + 0.02, "{peak}");
    }
}
