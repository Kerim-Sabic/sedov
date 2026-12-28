//! Finds the beacons' phases: clip the peaks, flatten the spectrum, repeat
//! until hardly any peaks are left. The result is part of the wire format, so
//! it is stored, one byte of phase per carrier, rather than computed.
//!
//! Run: cargo run --release --example design_beacon

use sedov_core::{complex::C32, fft::Fft, phy::*, rng::Rng};
use std::f64::consts::PI;

fn main() {
    let fft = Fft::new(N);
    let mut table = Vec::new();
    for channel in Channel::ALL {
        let count = channel.beacon_bands().len() * BAND_CARRIERS;
        let first = FIRST_CARRIER + channel.beacon_bands().start * BAND_CARRIERS;
        let quantise = |v: C32| (v.arg() as f64 / (2.0 * PI) * 256.0).round().rem_euclid(256.0) as u8;
        let wave = |tones: &[C32]| -> Vec<f32> {
            let mut f = vec![C32::ZERO; N];
            f[first..first + count].copy_from_slice(tones);
            fft.inverse(&mut f);
            let power = f.iter().map(|v| v.re * v.re).sum::<f32>() / N as f32;
            f.iter().map(|v| v.re / power.sqrt()).collect()
        };
        let silent = |c: usize| c % 8 == 4;
        let (crest, phases) = (0..40)
            .map(|seed| {
                let mut rng = Rng::new(seed);
                let mut tones: Vec<C32> =
                    (0..count).map(|c| if silent(c) { C32::ZERO } else { C32::cis(2.0 * PI * rng.unit()) }).collect();
                const PASSES: usize = 300;
                for pass in 0..PASSES {
                    let limit = 1.15 + 0.35 * pass as f32 / PASSES as f32;
                    let mut f: Vec<C32> = wave(&tones).iter().map(|v| C32::new(v.clamp(-limit, limit), 0.0)).collect();
                    fft.forward(&mut f);
                    for (c, t) in tones.iter_mut().enumerate().filter(|(c, _)| !silent(*c)) {
                        *t = C32::cis(f[first + c].arg() as f64);
                    }
                }
                let phases: Vec<u8> = tones.iter().map(|t| quantise(*t)).collect();
                let stored: Vec<C32> = (0..count)
                    .map(|c| if silent(c) { C32::ZERO } else { C32::cis(2.0 * PI * phases[c] as f64 / 256.0) })
                    .collect();
                let peak = wave(&stored).iter().fold(0.0f32, |m, v| m.max(v.abs()));
                (20.0 * peak.log10(), phases)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .unwrap();
        println!("{channel:?}: crest {crest:.2} dB");
        table.extend(phases);
    }
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/phy/beacon.bin");
    std::fs::write(path, &table).unwrap();
    println!("{} bytes in {path}", table.len());
}
