//! Power-of-two Fourier transforms with precomputed twiddles.

use crate::complex::C32;
use std::f64::consts::PI;

pub struct Fft {
    n: usize,
    rev: Vec<u32>,
    tw: Vec<C32>,
}

impl Fft {
    pub fn new(n: usize) -> Self {
        assert!(n.is_power_of_two() && n >= 2);
        let bits = n.trailing_zeros();
        let rev = (0..n as u32)
            .map(|i| i.reverse_bits() >> (32 - bits))
            .collect();
        let tw = (0..n / 2)
            .map(|k| C32::cis(-2.0 * PI * k as f64 / n as f64))
            .collect();
        Fft { n, rev, tw }
    }

    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.n
    }

    /// In-place forward transform, unscaled.
    pub fn forward(&self, x: &mut [C32]) {
        assert_eq!(x.len(), self.n);
        for i in 0..self.n {
            let j = self.rev[i] as usize;
            if i < j {
                x.swap(i, j);
            }
        }
        // First stage has trivial twiddles.
        for p in x.chunks_exact_mut(2) {
            let (a, b) = (p[0], p[1]);
            p[0] = a + b;
            p[1] = a - b;
        }
        let mut half = 2;
        while half < self.n {
            let stride = self.n / (2 * half);
            for block in x.chunks_exact_mut(2 * half) {
                let (lo, hi) = block.split_at_mut(half);
                for (k, (a, b)) in lo.iter_mut().zip(hi.iter_mut()).enumerate() {
                    let t = *b * self.tw[k * stride];
                    *b = *a - t;
                    *a += t;
                }
            }
            half *= 2;
        }
    }

    /// In-place inverse transform, scaled by 1/n.
    pub fn inverse(&self, x: &mut [C32]) {
        for v in x.iter_mut() {
            *v = v.conj();
        }
        self.forward(x);
        let k = 1.0 / self.n as f32;
        for v in x.iter_mut() {
            *v = v.conj().scale(k);
        }
    }
}

/// Transform of a real signal, by way of a complex one of half the length.
pub struct RealFft {
    n: usize,
    half: Fft,
    tw: Vec<C32>,
}

impl RealFft {
    /// `n` is the number of real samples.
    pub fn new(n: usize) -> Self {
        let tw = (0..=n / 2).map(|k| C32::cis(-2.0 * PI * k as f64 / n as f64)).collect();
        RealFft { n, half: Fft::new(n / 2), tw }
    }

    /// Bins `0..=n/2` of `x`, which may be shorter than `n`. Unscaled.
    pub fn forward(&self, x: &[f32]) -> Vec<C32> {
        let m = self.n / 2;
        let mut z = vec![C32::ZERO; m];
        for (z, p) in z.iter_mut().zip(x.chunks(2)) {
            *z = C32::new(p[0], p.get(1).copied().unwrap_or(0.0));
        }
        self.half.forward(&mut z);
        (0..=m)
            .map(|k| {
                let (a, b) = (z[k % m], z[(m - k) % m].conj());
                let (even, odd) = ((a + b).scale(0.5), (a - b).scale(0.5));
                even + C32::new(odd.im, -odd.re) * self.tw[k]
            })
            .collect()
    }

    /// The real signal with bins `0..=n/2`; undoes `forward`.
    pub fn inverse(&self, f: &[C32]) -> Vec<f32> {
        let m = self.n / 2;
        let mut z: Vec<C32> = (0..m)
            .map(|k| {
                let (a, b) = (f[k], f[m - k].conj());
                let (even, odd) = ((a + b).scale(0.5), (a - b).scale(0.5) * self.tw[k].conj());
                even + C32::new(-odd.im, odd.re)
            })
            .collect();
        self.half.inverse(&mut z);
        z.iter().flat_map(|v| [v.re, v.im]).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_transform_agrees_with_the_complex_one() {
        let n = 256;
        let x: Vec<f32> = (0..n).map(|i| (i as f32 * 0.7).sin() + (i as f32 * 0.031).cos()).collect();
        let mut want: Vec<C32> = x.iter().map(|&v| C32::new(v, 0.0)).collect();
        Fft::new(n).forward(&mut want);
        let real = RealFft::new(n);
        let got = real.forward(&x);
        assert_eq!(got.len(), n / 2 + 1);
        assert!(got.iter().zip(&want).all(|(a, b)| (*a - *b).abs() < 1e-3));
        assert!(real.inverse(&got).iter().zip(&x).all(|(a, b)| (a - b).abs() < 1e-5));
    }

    #[test]
    fn matches_the_definition() {
        let n = 64;
        let x: Vec<C32> = (0..n)
            .map(|i| C32::new((i as f32 * 0.7).sin(), (i as f32 * 1.3).cos()))
            .collect();
        let mut y = x.clone();
        Fft::new(n).forward(&mut y);
        for (k, got) in y.iter().enumerate() {
            let mut want = C32::ZERO;
            for (i, v) in x.iter().enumerate() {
                want += *v * C32::cis(-2.0 * PI * (k * i) as f64 / n as f64);
            }
            assert!((*got - want).abs() < 1e-3, "bin {k}: {got:?} vs {want:?}");
        }
    }

    #[test]
    fn round_trips() {
        let n = 4096;
        let x: Vec<C32> = (0..n)
            .map(|i| C32::new((i as f32 * 0.37).sin(), (i as f32 * 0.11).cos()))
            .collect();
        let mut y = x.clone();
        let fft = Fft::new(n);
        fft.forward(&mut y);
        fft.inverse(&mut y);
        assert!(x.iter().zip(&y).all(|(a, b)| (*a - *b).abs() < 1e-4));
    }
}
