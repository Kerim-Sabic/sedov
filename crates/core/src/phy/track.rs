//! Follows the other phone's clock and the motion of hands: where the next
//! symbol starts, and how fast that place drifts.

use super::{N, SYMBOL};
use crate::complex::C32;

/// How far off the first guess of the speed usually is, in samples per symbol.
const FIRST_GUESS: f64 = 0.15;
/// How much a hand changes that from one symbol to the next.
const TYPICAL_JERK: f64 = 0.08;

/// A Kalman filter over position and speed.
#[derive(Clone, Copy)]
pub(super) struct Track {
    /// Middle of the symbol's window, in received samples.
    pub centre: f64,
    /// Extra received samples per symbol.
    speed: f64,
    /// Covariance: position, both, speed.
    pp: f64,
    pv: f64,
    vv: f64,
}

impl Track {
    /// `start` is the first sample of the beacon's window, which defines what
    /// "on time" means. `step` is a first guess at received samples per
    /// transmitted sample.
    pub fn new(start: f64, step: f64) -> Self {
        let speed = (step - 1.0) * SYMBOL as f64;
        Track { centre: start + N as f64 / 2.0, speed, pp: 0.0, pv: 0.0, vv: FIRST_GUESS * FIRST_GUESS }
    }

    /// Received samples per transmitted sample.
    pub fn step(&self) -> f64 {
        1.0 + self.speed / SYMBOL as f64
    }

    /// Move on to the next symbol.
    pub fn next(&mut self) {
        let q = TYPICAL_JERK * TYPICAL_JERK;
        self.centre += SYMBOL as f64 + self.speed;
        self.pp += 2.0 * self.pv + self.vv + q / 4.0;
        self.pv += self.vv + q / 2.0;
        self.vv += q;
    }

    /// The sound skipped `by` samples.
    pub fn jump(&mut self, by: f64) {
        self.centre += by;
        self.pp += 1.0;
    }

    /// Compare the carriers' phases with what they should be. `points` holds
    /// (radians per sample, received times conjugate of expected, over noise
    /// power, expected power over noise power). Returns whether the estimate
    /// moved enough to look at the window again.
    pub fn correct(&mut self, points: &[(f32, C32, f32)]) -> bool {
        let prior = 1.0 / self.pp.max(1e-6);
        let score = |d: f64| {
            let gain: f32 = points
                .iter()
                .map(|(w, z, _)| {
                    let (s, c) = (*w * d as f32).sin_cos();
                    z.re * c - z.im * s
                })
                .sum();
            2.0 * gain as f64 - 0.5 * d * d * prior
        };
        // The likelihood has side peaks a carrier's period apart, so look around
        // first, then close in.
        const STEP: f64 = 0.2;
        let reach = ((4.0 * self.pp.sqrt()).min(3.0) / STEP).ceil() as i32;
        let (mut at, mut best) = (0.0, score(0.0));
        for i in (-reach..=reach).filter(|&i| i != 0) {
            let s = score(i as f64 * STEP);
            if s > best {
                (at, best) = (i as f64 * STEP, s);
            }
        }
        let mut step = STEP / 2.0;
        while step > 1e-3 {
            for d in [at - step, at + step] {
                let s = score(d);
                if s > best {
                    (at, best) = (d, s);
                }
            }
            step *= 0.5;
        }

        let information: f64 = points.iter().map(|(w, _, snr)| (2.0 * w * w * snr) as f64).sum();
        let left = 1.0 / (information + prior);
        let pull = self.pv / self.pp.max(1e-6);
        let turn = pull * at;
        self.centre += at;
        self.speed += turn;
        self.vv = (self.vv - pull * pull * (self.pp - left)).max(1e-8);
        self.pv = pull * left;
        self.pp = left;
        at.abs() > 0.004 || turn.abs() > 0.02
    }

    /// The two clocks' difference and any steady motion, in parts per million.
    pub fn drift_ppm(&self) -> f64 {
        self.speed / SYMBOL as f64 * 1e6
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;
    use std::f32::consts::TAU;

    #[test]
    fn locks_on_to_a_drifting_clock() {
        for drift in [-0.5, -0.2, 0.0, 0.3, 0.5] {
            let mut rng = Rng::new(5);
            let mut t = Track::new(0.0, 1.0 + (drift + 0.1) / SYMBOL as f64);
            let mut errors = Vec::new();
            for symbol in 1..12 {
                t.next();
                let truth = N as f64 / 2.0 + symbol as f64 * (SYMBOL as f64 + drift);
                let late = (truth - t.centre) as f32;
                let points: Vec<_> = (0..102)
                    .map(|i| {
                        let w = TAU * (80 + i * 16) as f32 / N as f32;
                        let snr = 10.0;
                        let hiss = C32::new(rng.gauss() as f32, rng.gauss() as f32).scale((snr / 2.0f32).sqrt());
                        (w, C32::cis(-(w * late) as f64).scale(snr) + hiss, snr)
                    })
                    .collect();
                t.correct(&points);
                errors.push((truth - t.centre).abs());
            }
            assert!(errors.iter().all(|&e| e < 0.08), "drift {drift}: {errors:.3?}");
            assert!((t.speed - drift).abs() < 0.08, "drift {drift}: {}", t.speed);
        }
    }
}
