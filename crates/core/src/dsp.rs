//! Fractional-delay reading and sample-rate conversion with windowed sincs.

use std::f64::consts::PI;

fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term, mut k) = (1.0, 1.0, 1.0);
    while term > 1e-12 * sum {
        term *= (x / (2.0 * k)).powi(2);
        sum += term;
        k += 1.0;
    }
    sum
}

/// Table of interpolation kernels, one per sub-sample phase.
pub struct Sinc {
    taps: usize,
    phases: usize,
    /// `phases + 1` rows of `taps` coefficients.
    table: Vec<f32>,
}

impl Sinc {
    /// `cutoff` is relative to the input Nyquist frequency.
    pub fn new(taps: usize, phases: usize, cutoff: f64, beta: f64) -> Self {
        let mut table = Vec::with_capacity((phases + 1) * taps);
        for p in 0..=phases {
            let frac = p as f64 / phases as f64;
            let row: Vec<f64> = (0..taps)
                .map(|i| {
                    // Distance from this tap to the point being read.
                    let t = i as f64 - (taps as f64 / 2.0 - 1.0) - frac;
                    let sinc = if t.abs() < 1e-9 { 1.0 } else { (PI * cutoff * t).sin() / (PI * cutoff * t) };
                    let w = (t / (taps as f64 / 2.0)).clamp(-1.0, 1.0);
                    sinc * bessel_i0(beta * (1.0 - w * w).sqrt()) / bessel_i0(beta)
                })
                .collect();
            let gain: f64 = row.iter().sum();
            table.extend(row.iter().map(|v| (v / gain) as f32));
        }
        Sinc { taps, phases, table }
    }

    pub fn taps(&self) -> usize {
        self.taps
    }

    /// Samples needed before the integer read position.
    pub fn reach_back(&self) -> usize {
        self.taps / 2 - 1
    }

    /// Value at `index + frac`, where `x[index - reach_back() ..]` holds `taps` samples.
    #[inline]
    pub fn read(&self, window: &[f32], frac: f64) -> f32 {
        let p = frac * self.phases as f64;
        let i = (p as usize).min(self.phases - 1);
        let mix = (p - i as f64) as f32;
        let a = &self.table[i * self.taps..(i + 1) * self.taps];
        let b = &self.table[(i + 1) * self.taps..(i + 2) * self.taps];
        let (mut sa, mut sb) = (0.0f32, 0.0f32);
        for ((&x, &a), &b) in window[..self.taps].iter().zip(a).zip(b) {
            sa += x * a;
            sb += x * b;
        }
        sa + (sb - sa) * mix
    }
}

/// Streaming converter between arbitrary sample rates.
pub struct Resampler {
    sinc: Option<Sinc>,
    step: f64,
    buf: Vec<f32>,
    pos: f64,
}

impl Resampler {
    pub fn new(from: f64, to: f64) -> Self {
        if (from - to).abs() < 1e-6 {
            return Resampler { sinc: None, step: 1.0, buf: Vec::new(), pos: 0.0 };
        }
        // When slowing down, the filter must also remove what would alias.
        let ratio = (to / from).min(1.0);
        let taps = ((48.0 / ratio).ceil() as usize).next_multiple_of(2);
        let sinc = Sinc::new(taps, 512, ratio * 0.985, 7.0);
        let lead = sinc.reach_back();
        Resampler { sinc: Some(sinc), step: from / to, buf: vec![0.0; lead], pos: lead as f64 }
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        let Some(sinc) = &self.sinc else {
            out.extend_from_slice(input);
            return;
        };
        self.buf.extend_from_slice(input);
        let back = sinc.reach_back();
        loop {
            let i = self.pos as usize;
            if i - back + sinc.taps() > self.buf.len() {
                break;
            }
            out.push(sinc.read(&self.buf[i - back..], self.pos - i as f64));
            self.pos += self.step;
        }
        let drop = (self.pos as usize - back).min(self.buf.len());
        self.buf.drain(..drop);
        self.pos -= drop as f64;
    }

    /// Convert a finished clip in one go, flushing the filter's tail.
    pub fn convert(input: &[f32], from: f64, to: f64) -> Vec<f32> {
        let mut r = Resampler::new(from, to);
        let mut out = Vec::with_capacity((input.len() as f64 * to / from) as usize + 64);
        r.process(input, &mut out);
        if let Some(s) = &r.sinc {
            let tail = vec![0.0; s.taps()];
            r.process(&tail, &mut out);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: f64, hz: f64, n: usize) -> Vec<f32> {
        (0..n).map(|i| (2.0 * PI * hz * i as f64 / rate).sin() as f32).collect()
    }

    fn error_db(got: &[f32], want: &[f32]) -> f64 {
        let mid = 200..got.len().min(want.len()) - 200;
        let e: f64 = mid.clone().map(|i| (got[i] - want[i]).powi(2) as f64).sum();
        let s: f64 = mid.map(|i| want[i].powi(2) as f64).sum();
        10.0 * (e / s).log10()
    }

    #[test]
    fn conversion_keeps_the_whole_band_clean() {
        for (from, to) in [(44_100.0, 48_000.0), (48_000.0, 44_100.0), (96_000.0, 48_000.0)] {
            for hz in [1_000.0, 9_000.0, 17_500.0, 19_500.0] {
                let got = Resampler::convert(&tone(from, hz, 9_600), from, to);
                let db = error_db(&got, &tone(to, hz, got.len()));
                assert!(db < -40.0, "{from}->{to} at {hz} Hz: {db:.1} dB");
            }
        }
    }

    #[test]
    fn streaming_equals_one_shot() {
        let x = tone(44_100.0, 5_000.0, 5_000);
        let whole = Resampler::convert(&x, 44_100.0, 48_000.0);
        let mut r = Resampler::new(44_100.0, 48_000.0);
        let mut parts = Vec::new();
        x.chunks(128).for_each(|c| r.process(c, &mut parts));
        // Rounding may pick either of two neighbouring kernels at whole samples.
        assert!(parts.iter().zip(&whole).all(|(a, b)| (a - b).abs() < 5e-4));
    }
}
