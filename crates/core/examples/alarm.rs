//! How often the receiver mistakes other sounds for a phone that is sending.
//!
//! Run: cargo run --release --example alarm [minutes]

use sedov_core::phy::rx::{Event, Receiver};
use sedov_core::phy::SAMPLE_RATE;
use sedov_core::rng::Rng;
use std::f64::consts::TAU;

/// One sample at a time, by time in seconds.
type Sound = Box<dyn FnMut(f64, &mut Rng) -> f64 + Send>;

fn sounds() -> Vec<(&'static str, Sound)> {
    let mut low = [0.0f64; 3];
    let hiss: Sound = Box::new(|_, r| r.gauss() * 0.1);
    let rumble: Sound = Box::new(move |_, r| {
        let w = r.gauss();
        low[0] = 0.997 * low[0] + 0.03 * w;
        low[1] = 0.96 * low[1] + 0.05 * w;
        low[2] = 0.6 * low[2] + 0.06 * w;
        low.iter().sum::<f64>()
    });
    // Changing chords with overtones and a beat.
    let music: Sound = Box::new(|t, r| {
        let bar = (t / 0.5) as u64;
        let mut chord = Rng::new(bar / 4);
        let root = 110.0 * 2f64.powf((chord.next_u32() % 12) as f64 / 12.0);
        let beat = (-(t % 0.5) * 9.0).exp();
        let tones: f64 = [1.0, 1.26, 1.5, 2.0]
            .iter()
            .flat_map(|i| (1..=12).map(move |h| (TAU * root * i * h as f64 * t).sin() / h as f64))
            .sum();
        0.05 * tones + 0.3 * beat * r.gauss()
    });
    // Syllables of a buzzing voice with moving resonances.
    let speech: Sound = Box::new(|t, r| {
        let pitch = 120.0 + 30.0 * (t * 2.1).sin();
        let open = ((t * 4.3).sin() * 1.5 + (t * 0.7).sin()).clamp(0.0, 1.0);
        let [f1, f2] = [500.0 + 250.0 * (t * 3.7).sin(), 1700.0 + 600.0 * (t * 2.9).sin()];
        let voice: f64 = (1..40)
            .map(|h| {
                let f = h as f64 * pitch;
                let gain = 1.0 / (1.0 + ((f - f1) / 120.0).powi(2)) + 0.6 / (1.0 + ((f - f2) / 180.0).powi(2));
                gain * (TAU * h as f64 * (120.0 * t - 14.3 * (t * 2.1).cos())).sin()
            })
            .sum();
        0.3 * open * voice + 0.12 * (1.0 - open) * r.gauss()
    });
    // Sweeps, like birds, alarms and swiping credit cards.
    let sweeps: Sound = Box::new(|t, _| {
        let (n, p) = ((t / 0.3) as u64, t % 0.3);
        let mut r = Rng::new(n);
        let (from, slope) = (r.range(500.0, 15000.0), r.range(-15000.0, 15000.0));
        0.4 * (TAU * (from * p + slope * p * p / 2.0)).sin()
    });
    vec![("hiss", hiss), ("rumble", rumble), ("music", music), ("speech", speech), ("sweeps", sweeps)]
}

fn main() {
    let minutes: f64 = std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(5.0);
    println!("{minutes} minutes of each\n\nsound     noticed   headers that passed their checksum");
    std::thread::scope(|s| {
        for (name, mut sound) in sounds() {
            s.spawn(move || {
                let (mut rx, mut rng) = (Receiver::new(), Rng::new(7));
                let (mut noticed, mut headers) = (0, 0);
                let mut chunk = [0f32; 960];
                for i in 0..(minutes * 60.0 * SAMPLE_RATE) as usize / 960 {
                    for (k, v) in chunk.iter_mut().enumerate() {
                        *v = sound((i * 960 + k) as f64 / SAMPLE_RATE, &mut rng) as f32;
                    }
                    rx.push(&chunk);
                    while let Some(e) = rx.poll() {
                        match e {
                            Event::Beacon { .. } => noticed += 1,
                            Event::Header { .. } => headers += 1,
                            _ => {}
                        }
                    }
                }
                println!("{name:<9} {noticed:>7}   {headers}");
            });
        }
    });
}
