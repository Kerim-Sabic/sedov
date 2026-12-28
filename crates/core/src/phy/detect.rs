//! Listens for the beacon that opens every frame.
//!
//! The input spectrum is flattened before correlating, so hum, speech or a
//! speaker's uneven response change nothing: in noise the detector's output
//! always has the same statistics, and one threshold fits every room.

use super::{tx::Beacon, Channel, BAND_CARRIERS, FIRST_CARRIER, N};
use crate::complex::C32;
use crate::fft::Fft;

/// Samples the detector looks at in one go.
pub const WINDOW: usize = 2 * N;
/// Correlation power, in units of its average in noise, that counts as a beacon.
/// Pure noise gets there about once in half an hour.
const THRESHOLD: f32 = 19.0;

#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub channel: Channel,
    /// Sample at which the strongest path of the beacon begins, guard excluded.
    pub start: u64,
    pub score: f32,
}

struct Template {
    channel: Channel,
    first_bin: usize,
    /// Conjugated spectrum of the beacon, unit energy.
    bins: Vec<C32>,
}

pub struct Detector {
    fft: Fft,
    templates: Vec<Template>,
    spectrum: Vec<C32>,
    work: Vec<C32>,
}

impl Detector {
    pub(super) fn new(beacons: &[Beacon; 2]) -> Self {
        let fft = Fft::new(WINDOW);
        let templates = Channel::ALL
            .into_iter()
            .map(|channel| {
                let mut f: Vec<C32> = beacons[channel as usize].wave.iter().map(|&v| C32::new(v, 0.0)).collect();
                f.resize(WINDOW, C32::ZERO);
                fft.forward(&mut f);
                let bands = channel.beacon_bands();
                let first_bin = 2 * (FIRST_CARRIER + bands.start * BAND_CARRIERS);
                let bins = &f[first_bin..first_bin + 2 * bands.len() * BAND_CARRIERS];
                let energy: f32 = bins.iter().map(|b| b.norm_sqr()).sum();
                Template {
                    channel,
                    first_bin,
                    bins: bins.iter().map(|b| b.conj().scale(1.0 / energy.sqrt())).collect(),
                }
            })
            .collect();
        Detector { fft, templates, spectrum: vec![C32::ZERO; WINDOW], work: vec![C32::ZERO; WINDOW] }
    }

    /// Search `WINDOW` samples for a beacon that starts in the first `N` of them.
    /// `at` is the index of the window's first sample.
    pub fn scan(&mut self, at: u64, window: &[f32]) -> Option<Hit> {
        for (s, &v) in self.spectrum.iter_mut().zip(window) {
            *s = C32::new(v, 0.0);
        }
        self.fft.forward(&mut self.spectrum);

        let mut best: Option<Hit> = None;
        for t in &self.templates {
            self.work.fill(C32::ZERO);
            whiten(&self.spectrum[t.first_bin..][..t.bins.len()], &t.bins, &mut self.work[t.first_bin..]);
            // The input is conjugated, so this forward transform inverts it.
            self.fft.forward(&mut self.work);
            for (lag, v) in self.work[..N].iter().enumerate() {
                let score = v.norm_sqr();
                if score > THRESHOLD && best.is_none_or(|h| score > h.score) {
                    best = Some(Hit { channel: t.channel, start: at + lag as u64, score });
                }
            }
        }
        best
    }
}

/// Divide by the local spectral envelope, multiply by the template, conjugate.
fn whiten(x: &[C32], template: &[C32], out: &mut [C32]) {
    const HALF: usize = 24;
    // Running sums over a spectrum with 80 dB between its peaks and valleys
    // need the extra digits.
    let mut sums = Vec::with_capacity(x.len() + 1);
    let mut sum = 0.0f64;
    sums.push(0.0);
    for v in x {
        sum += v.norm_sqr() as f64;
        sums.push(sum);
    }
    let least = 1e-10 * sum / x.len() as f64 + 1e-30;
    for i in 0..x.len() {
        let (a, b) = (i.saturating_sub(HALF), (i + HALF + 1).min(x.len()));
        let level = (sums[b] - sums[a]) / (b - a) as f64 + least;
        out[i] = (x[i] * template[i]).conj().scale(1.0 / level.sqrt() as f32);
    }
}
