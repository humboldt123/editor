//! Small hand-written DSP for the mixer: biquads (RBJ / Butterworth), a
//! zero-phase forward-backward filter that matches scipy's `sosfiltfilt`,
//! BS.1770 loudness, and the 2x-oversampled peak detector the limiter uses.
//! Everything runs in f64 like the numpy original.

use std::f64::consts::PI;

/// One second-order section: [b0, b1, b2, 1, a1, a2] (normalized by a0).
pub type Sos = [f64; 6];

fn norm(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Sos {
    [b0 / a0, b1 / a0, b2 / a0, 1.0, a1 / a0, a2 / a0]
}

/// 2nd-order Butterworth low-pass (scipy `butter(2, fc, "low")`).
pub fn butter_lp(fc: f64, sr: f64) -> Sos {
    let w0 = 2.0 * PI * fc / sr;
    let (c, alpha) = (w0.cos(), w0.sin() / (2.0 * std::f64::consts::FRAC_1_SQRT_2));
    norm((1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0, 1.0 + alpha, -2.0 * c, 1.0 - alpha)
}

/// 2nd-order Butterworth high-pass (scipy `butter(2, fc, "high")`).
pub fn butter_hp(fc: f64, sr: f64) -> Sos {
    let w0 = 2.0 * PI * fc / sr;
    let (c, alpha) = (w0.cos(), w0.sin() / (2.0 * std::f64::consts::FRAC_1_SQRT_2));
    norm((1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0, 1.0 + alpha, -2.0 * c, 1.0 - alpha)
}

/// RBJ peaking EQ (music_mix.py `peaking_biquad`).
pub fn peaking(f0: f64, gain_db: f64, q: f64, sr: f64) -> Sos {
    let a = 10f64.powf(gain_db / 40.0);
    let w0 = 2.0 * PI * f0 / sr;
    let alpha = w0.sin() / (2.0 * q);
    let c = w0.cos();
    norm(1.0 + alpha * a, -2.0 * c, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * c, 1.0 - alpha / a)
}

/// Run a cascade in place (transposed direct form II), starting from state `zi`.
fn sosfilt(sos: &[Sos], x: &mut [f64], zi: &mut [[f64; 2]]) {
    for (s, z) in sos.iter().zip(zi.iter_mut()) {
        let [b0, b1, b2, _, a1, a2] = *s;
        let (mut z1, mut z2) = (z[0], z[1]);
        for v in x.iter_mut() {
            let xi = *v;
            let y = b0 * xi + z1;
            z1 = b1 * xi - a1 * y + z2;
            z2 = b2 * xi - a2 * y;
            *v = y;
        }
        *z = [z1, z2];
    }
}

/// Filter once, forward, from rest.
pub fn filter(sos: &[Sos], x: &mut [f64]) {
    let mut zi = vec![[0.0; 2]; sos.len()];
    sosfilt(sos, x, &mut zi);
}

/// Steady-state state for a unit step (scipy `sosfilt_zi`).
fn sos_zi(sos: &[Sos]) -> Vec<[f64; 2]> {
    let mut scale = 1.0;
    sos.iter()
        .map(|&[b0, b1, b2, _, a1, a2]| {
            let y = (b0 + b1 + b2) / (1.0 + a1 + a2);
            let z2 = b2 - a2 * y;
            let z1 = b1 - a1 * y + z2;
            let out = [z1 * scale, z2 * scale];
            scale *= y;
            out
        })
        .collect()
}

/// Zero-phase filtering like scipy `sosfiltfilt` (odd extension, default padlen).
pub fn filtfilt(sos: &[Sos], x: &[f64]) -> Vec<f64> {
    let n = x.len();
    if n == 0 {
        return vec![];
    }
    let pad = (3 * (2 * sos.len() + 1)).min(n - 1);
    let mut ext = Vec::with_capacity(n + 2 * pad);
    for i in (1..=pad).rev() {
        ext.push(2.0 * x[0] - x[i]);
    }
    ext.extend_from_slice(x);
    for i in 1..=pad {
        ext.push(2.0 * x[n - 1] - x[n - 1 - i]);
    }
    let zi = sos_zi(sos);
    let mut z: Vec<[f64; 2]> = zi.iter().map(|s| [s[0] * ext[0], s[1] * ext[0]]).collect();
    sosfilt(sos, &mut ext, &mut z);
    ext.reverse();
    let mut z: Vec<[f64; 2]> = zi.iter().map(|s| [s[0] * ext[0], s[1] * ext[0]]).collect();
    sosfilt(sos, &mut ext, &mut z);
    ext.reverse();
    ext[pad..pad + n].to_vec()
}

/// numpy `hanning(m)` normalized to sum 1.
pub fn hann_kernel(m: usize) -> Vec<f64> {
    let mut k: Vec<f64> = (0..m).map(|i| if m == 1 { 1.0 } else { 0.5 - 0.5 * (2.0 * PI * i as f64 / (m - 1) as f64).cos() }).collect();
    let s: f64 = k.iter().sum();
    k.iter_mut().for_each(|v| *v /= s);
    k
}

/// numpy `convolve(x, k, "same")` for an odd, symmetric kernel (zero outside x).
pub fn convolve_same(x: &[f64], k: &[f64]) -> Vec<f64> {
    let h = k.len() / 2;
    let n = x.len();
    (0..n)
        .map(|i| {
            let lo = i.saturating_sub(h);
            let hi = (i + h).min(n - 1);
            let mut acc = 0.0;
            for (j, xv) in x[lo..=hi].iter().enumerate() {
                acc += xv * k[lo + j + h - i];
            }
            acc
        })
        .collect()
}

/// Centered running max over `size` (odd) samples (scipy `maximum_filter1d`, edges clamp).
pub fn running_max(x: &[f64], size: usize) -> Vec<f64> {
    running_max_window(x, size / 2, size / 2)
}

/// Running max over [i - before, i + after] (clamped at the ends; scipy's
/// "reflect" edges only repeat edge values, which don't change a max). An
/// even scipy `size` is before = size / 2, after = size / 2 - 1.
pub fn running_max_window(x: &[f64], before: usize, after: usize) -> Vec<f64> {
    let n = x.len();
    let mut out = vec![0.0; n];
    let mut dq: std::collections::VecDeque<usize> = Default::default();
    let mut next = 0;
    for (i, o) in out.iter_mut().enumerate() {
        let hi = (i + after).min(n - 1);
        while next <= hi {
            while dq.back().is_some_and(|&b| x[b] <= x[next]) {
                dq.pop_back();
            }
            dq.push_back(next);
            next += 1;
        }
        while dq.front().is_some_and(|&f| f + before < i) {
            dq.pop_front();
        }
        *o = x[*dq.front().unwrap()];
    }
    out
}

fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    for k in 1..50 {
        term *= (x / 2.0) * (x / 2.0) / (k as f64 * k as f64);
        sum += term;
        if term < 1e-12 * sum {
            break;
        }
    }
    sum
}

/// The odd-phase taps of scipy `resample_poly(x, 2, 1)`'s filter
/// (firwin(41, 0.5, kaiser 5.0) * 2): the in-between samples.
fn halfband_odd() -> Vec<(isize, f64)> {
    let n = 41;
    let m = (n - 1) as f64 / 2.0;
    let beta = 5.0;
    let mut h: Vec<f64> = (0..n)
        .map(|i| {
            let t = i as f64 - m;
            let sinc = if t == 0.0 { 1.0 } else { (PI * 0.5 * t).sin() / (PI * 0.5 * t) };
            let w = bessel_i0(beta * (1.0 - (t / m).powi(2)).max(0.0).sqrt()) / bessel_i0(beta);
            0.5 * sinc * w
        })
        .collect();
    let s: f64 = h.iter().sum();
    h.iter_mut().for_each(|v| *v = *v / s * 2.0);
    // y[2m+1] = sum over odd j of h[j] * x[(2m + 21 - j) / 2]
    (0..n).filter(|j| j % 2 == 1).map(|j| (((21 - j as isize) / 2), h[j])).collect()
}

/// Per-frame peak over both channels, including the 2x-oversampled
/// in-between samples (a true-peak estimate).
pub fn true_peak(l: &[f64], r: &[f64]) -> Vec<f64> {
    let taps = halfband_odd();
    let n = l.len();
    let at = |x: &[f64], i: isize| if i >= 0 && (i as usize) < n { x[i as usize] } else { 0.0 };
    (0..n)
        .map(|i| {
            let mut p = l[i].abs().max(r[i].abs());
            for x in [l, r] {
                let mut acc = 0.0;
                for &(o, h) in &taps {
                    acc += h * at(x, i as isize + o);
                }
                p = p.max(acc.abs());
            }
            p
        })
        .collect()
}

/// BS.1770 integrated loudness (LUFS) of stereo at 48 kHz: K-weighting,
/// 400 ms blocks with 75% overlap, -70 LUFS absolute and -10 LU relative gates.
pub fn integrated_lufs(chans: &[&[f64]], sr: f64) -> f64 {
    // K-weighting biquads (the standard 48 kHz coefficients, recomputed for sr)
    let shelf = {
        let (f0, g, q) = (1681.974450955533, 3.999843853973347, 0.7071752369554196);
        let k = (PI * f0 / sr).tan();
        let vh = 10f64.powf(g / 20.0);
        let vb = vh.powf(0.4996667741545416);
        let a0 = 1.0 + k / q + k * k;
        norm(vh + vb * k / q + k * k, 2.0 * (k * k - vh), vh - vb * k / q + k * k, a0, 2.0 * (k * k - 1.0), 1.0 - k / q + k * k)
    };
    let hp = {
        let (f0, q) = (38.13547087602444, 0.5003270373238773);
        let k = (PI * f0 / sr).tan();
        let a0 = 1.0 + k / q + k * k;
        // b stays [1, -2, 1] (pyloudnorm / the BS.1770 reference)
        [1.0, -2.0, 1.0, 1.0, 2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0]
    };
    let kw: Vec<Vec<f64>> = chans
        .iter()
        .map(|c| {
            let mut v = c.to_vec();
            filter(&[shelf, hp], &mut v);
            v
        })
        .collect();
    let n = kw.first().map_or(0, |c| c.len());
    let (blk, hop) = ((0.4 * sr) as usize, (0.1 * sr) as usize);
    if n < blk {
        return -70.0;
    }
    let mut powers = vec![];
    let mut s = 0;
    while s + blk <= n {
        let z: f64 = kw.iter().map(|c| c[s..s + blk].iter().map(|v| v * v).sum::<f64>() / blk as f64).sum();
        powers.push(z);
        s += hop;
    }
    let lufs = |z: f64| -0.691 + 10.0 * z.max(1e-20).log10();
    let abs: Vec<f64> = powers.into_iter().filter(|&z| lufs(z) > -70.0).collect();
    if abs.is_empty() {
        return -70.0;
    }
    let rel = lufs(abs.iter().sum::<f64>() / abs.len() as f64) - 10.0;
    let gated: Vec<f64> = abs.into_iter().filter(|&z| lufs(z) > rel).collect();
    if gated.is_empty() {
        return -70.0;
    }
    lufs(gated.iter().sum::<f64>() / gated.len() as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filtfilt_passes_dc_and_kills_hf() {
        let x = vec![1.0; 2000];
        let y = filtfilt(&[butter_lp(350.0, 48000.0)], &x);
        assert!(y.iter().all(|v| (v - 1.0).abs() < 1e-9));
        let hf: Vec<f64> = (0..48000).map(|i| (2.0 * PI * 8000.0 * i as f64 / 48000.0).sin()).collect();
        let y = filtfilt(&[butter_lp(350.0, 48000.0)], &hf);
        assert!(y[1000..47000].iter().all(|v| v.abs() < 1e-3));
    }
    #[test]
    fn running_max_windows() {
        let x = [0.0, 5.0, 1.0, 0.0, 0.0, 3.0, 0.0];
        assert_eq!(running_max(&x, 3), vec![5.0, 5.0, 5.0, 1.0, 3.0, 3.0, 3.0]);
        // scipy maximum_filter1d(x, 4): window [i-2, i+1]
        assert_eq!(running_max_window(&x, 2, 1), vec![5.0, 5.0, 5.0, 5.0, 3.0, 3.0, 3.0]);
    }
    #[test]
    fn halfband_interpolates_a_sine() {
        // a slow sine's in-between samples are close to the true values
        let w = 2.0 * PI * 1000.0 / 48000.0;
        let x: Vec<f64> = (0..4800).map(|i| (w * i as f64).sin()).collect();
        let taps = halfband_odd();
        let i = 2000;
        let acc: f64 = taps.iter().map(|&(o, h)| h * x[(i as isize + o) as usize]).sum();
        assert!((acc - (w * (i as f64 + 0.5)).sin()).abs() < 1e-3, "{acc}");
    }
    #[test]
    fn lufs_of_full_scale_1k_sine() {
        // a 0 dBFS 997 Hz sine reads -3.01 LUFS per channel, so 0 LUFS in both
        let x: Vec<f64> = (0..48000 * 3).map(|i| (2.0 * PI * 997.0 * i as f64 / 48000.0).sin()).collect();
        let l = integrated_lufs(&[&x, &x], 48000.0);
        assert!((l - 0.0).abs() < 1.0, "{l}");
    }
}
