//! Gray-mapped square QAM with soft demapping.

use crate::complex::C32;

/// Scale that gives a square constellation of `4^half` points unit power.
#[inline]
fn unit(half: usize) -> f32 {
    (1.5 / ((1u32 << (2 * half)) - 1) as f32).sqrt()
}

/// One axis: `half` bits to an odd integer level. Bit 0 is the sign.
fn level(bits: &[u8]) -> f32 {
    let mut v = 0i32;
    for (i, &b) in bits.iter().enumerate().rev() {
        let step = 1 << (bits.len() - 1 - i);
        v = (1 - 2 * b as i32) * (step - v);
    }
    v as f32
}

/// Map 2, 4, 6 or 8 bits to a point of unit average power.
pub fn map(bits: &[u8]) -> C32 {
    let half = bits.len() / 2;
    let (i, q) = bits.split_at(half);
    C32::new(level(i), level(q)).scale(unit(half))
}

/// Precomputed levels for soft demapping.
pub struct Demapper {
    /// `axes[half - 1]` lists every (level, bit pattern) of one axis.
    axes: [Vec<(f32, u8)>; 4],
}

impl Default for Demapper {
    fn default() -> Self {
        Self::new()
    }
}

impl Demapper {
    pub fn new() -> Self {
        Demapper {
            axes: std::array::from_fn(|h| {
                let half = h + 1;
                (0..1u8 << half)
                    .map(|p| {
                        let bits: Vec<u8> = (0..half).map(|i| p >> i & 1).collect();
                        (level(&bits) * unit(half), p)
                    })
                    .collect()
            }),
        }
    }

    /// Log-likelihood ratios (positive means 0) for a received point.
    /// `precision` is 1 / noise power.
    pub fn soft(&self, z: C32, bits: usize, precision: f32, out: &mut Vec<f32>) {
        let half = bits / 2;
        let axis = &self.axes[half - 1];
        for y in [z.re, z.im] {
            if half == 1 {
                // Exact for QPSK and by far the most common case.
                out.push(4.0 * axis[0].0 * y * precision);
                continue;
            }
            let mut best = [[f32::MAX; 2]; 4];
            for &(lv, pattern) in axis {
                let d = (y - lv) * (y - lv);
                for (i, b) in best.iter_mut().enumerate().take(half) {
                    let slot = &mut b[(pattern >> i & 1) as usize];
                    *slot = slot.min(d);
                }
            }
            out.extend(best.iter().take(half).map(|b| (b[1] - b[0]) * precision));
        }
    }

    /// Expected transmitted point given what was received, and the variance of
    /// that guess: decisive when the evidence is, near zero when it is not.
    /// `hints` are log-likelihood ratios for the bits from elsewhere, if any.
    pub fn expect(&self, z: C32, bits: usize, precision: f32, hints: Option<&[f32]>) -> (C32, f32) {
        let half = bits / 2;
        let axis = &self.axes[half - 1];
        let guess = |y: f32, hints: Option<&[f32]>| -> (f32, f32) {
            if half == 1 {
                let a = axis[0].0.abs();
                let m = a * (2.0 * a * y * precision + 0.5 * hints.map_or(0.0, |h| h[0])).tanh();
                return (m, a * a - m * m);
            }
            let mut cost = [0.0f32; 16];
            for (cost, &(lv, pattern)) in cost.iter_mut().zip(axis) {
                *cost = (y - lv) * (y - lv) * precision;
                for (i, h) in hints.unwrap_or(&[]).iter().enumerate() {
                    *cost -= if pattern >> i & 1 == 0 { 0.5 * h } else { -0.5 * h };
                }
            }
            let cost = &cost[..axis.len()];
            let least = cost.iter().copied().fold(f32::MAX, f32::min);
            let (mut w, mut s, mut s2) = (0.0, 0.0, 0.0);
            for (&(lv, _), c) in axis.iter().zip(cost) {
                if c - least < 12.0 {
                    let p = (least - c).exp();
                    w += p;
                    s += p * lv;
                    s2 += p * lv * lv;
                }
            }
            let m = s / w;
            (m, (s2 / w - m * m).max(0.0))
        };
        let (re, vr) = guess(z.re, hints.map(|h| &h[..half]));
        let (im, vi) = guess(z.im, hints.map(|h| &h[half..]));
        (C32::new(re, im), vr + vi)
    }

    /// Nearest constellation point.
    pub fn nearest(&self, z: C32, bits: usize) -> C32 {
        let half = bits / 2;
        let u = unit(half);
        let top = (1i32 << half) - 1;
        let snap = |y: f32| {
            let k = ((y / u + top as f32) * 0.5).round().clamp(0.0, top as f32);
            (2.0 * k - top as f32) * u
        };
        C32::new(snap(z.re), snap(z.im))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patterns(bits: usize) -> impl Iterator<Item = Vec<u8>> {
        (0..1u32 << bits).map(move |p| (0..bits).map(|i| (p >> i & 1) as u8).collect())
    }

    #[test]
    fn unit_power_and_gray_neighbours() {
        for bits in [2, 4, 6, 8] {
            let pts: Vec<(Vec<u8>, C32)> = patterns(bits).map(|b| (b.clone(), map(&b))).collect();
            let power: f32 = pts.iter().map(|p| p.1.norm_sqr()).sum::<f32>() / pts.len() as f32;
            assert!((power - 1.0).abs() < 1e-4);
            let gap = 2.0 * unit(bits / 2);
            for (a, pa) in &pts {
                for (b, pb) in &pts {
                    if ((*pa - *pb).abs() - gap).abs() < 1e-3 {
                        assert_eq!(a.iter().zip(b).filter(|(x, y)| x != y).count(), 1);
                    }
                }
            }
        }
    }

    #[test]
    fn hints_settle_what_noise_leaves_open() {
        let d = Demapper::new();
        for bits in [2, 4, 6, 8] {
            for p in patterns(bits) {
                let hints: Vec<f32> = p.iter().map(|&b| if b == 0 { 30.0 } else { -30.0 }).collect();
                let (point, variance) = d.expect(C32::new(0.1, -0.2), bits, 1.0, Some(&hints));
                assert!((point - map(&p)).abs() < 1e-3 && variance < 1e-3);
            }
        }
    }

    #[test]
    fn soft_bits_recover_the_input() {
        let d = Demapper::new();
        for bits in [2, 4, 6, 8] {
            for p in patterns(bits) {
                let z = map(&p);
                assert!((d.nearest(z, bits) - z).abs() < 1e-5);
                let mut llr = Vec::new();
                d.soft(z, bits, 10.0, &mut llr);
                let hard: Vec<u8> = llr.iter().map(|&l| (l < 0.0) as u8).collect();
                assert_eq!(hard, p);
            }
        }
    }
}
