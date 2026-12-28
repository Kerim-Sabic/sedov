//! A virtual room with two virtual phones, for testing without either.
//!
//! Models what actually hurts an acoustic link: wall reflections, the uneven
//! response of tiny speakers and microphones, distortion, background noise,
//! mismatched clocks and hands that will not hold still. It is not used by
//! the app itself.

use crate::complex::C32;
use crate::dsp::Sinc;
use crate::fft::Fft;
use crate::phy::SAMPLE_RATE;
use crate::rng::Rng;
use crate::station::{Event, Station};
use std::collections::VecDeque;
use std::f64::consts::PI;

const SPEED_OF_SOUND: f64 = 343.0;
/// Loudness of our signal one metre from a phone at high volume, dB SPL.
const LEVEL_AT_1M: f64 = 65.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Noise {
    /// Falls 3 dB per octave: ventilation, traffic, a quiet house.
    Pink,
    /// People talking: pink, but loudest below 4 kHz and coming in syllables.
    Speech,
}

#[derive(Clone, Debug)]
pub struct Scene {
    /// Between the phones, metres.
    pub distance: f64,
    /// Room dimensions, metres.
    pub room: [f64; 3],
    /// Seconds for echoes to fall by 60 dB.
    pub rt60: f64,
    /// Background noise from 1 to 20 kHz, dB SPL.
    pub noise_db: f64,
    pub noise: Noise,
    /// Difference between the phones' clocks.
    pub drift_ppm: f64,
    /// 0 is lying on a table, 1 is held in the hand, 3 is fidgeting.
    pub shake: f64,
    /// 0 is an ideal speaker, 1 is a phone near full volume.
    pub distortion: f64,
    /// Give each phone an uneven frequency response.
    pub coloured: bool,
    /// Hard upper limit of the microphone path, if the system imposes one.
    pub lowpass_hz: Option<f64>,
    pub seed: u64,
    /// Another number is another moment in the same place: hands and noise
    /// differ, the room and the phones do not.
    pub moment: u64,
}

impl Scene {
    /// A furnished room, phones in hand, someone's fridge humming.
    pub fn home(distance: f64, seed: u64) -> Self {
        let mut rng = Rng::new(seed ^ 0x5CE4E);
        Scene {
            distance,
            room: [rng.range(3.0, 6.0), rng.range(3.0, 5.0), 2.6],
            rt60: rng.range(0.25, 0.55),
            noise_db: 40.0,
            noise: Noise::Pink,
            drift_ppm: rng.range(-60.0, 60.0),
            shake: 1.0,
            distortion: 1.0,
            coloured: true,
            lowpass_hz: None,
            seed,
            moment: 0,
        }
    }

    /// What the second phone records while the first plays `sound`, both at 48 kHz.
    pub fn transmit(&self, sound: &[f32]) -> Vec<f32> {
        let mut rng = Rng::new(self.seed);
        let mut x: Vec<f32> = sound.to_vec();
        if self.distortion > 0.0 {
            let drive = 0.55 * self.distortion as f32;
            x.iter_mut().for_each(|v| *v = (*v * drive).tanh() / drive);
        }
        if self.coloured {
            x = convolve(&x, &device_response(&mut rng, 300.0, 900.0, 6.0));
            x = convolve(&x, &device_response(&mut rng, 40.0, 120.0, 3.0));
        }

        // Every arrival direction sees the hand's motion differently, which is
        // what makes real echoes shimmer.
        let paths = self.impulse_response(&mut rng);
        if self.moment > 0 {
            rng = Rng::new(rng.next_u64() ^ self.moment);
        }
        let axes: [[f64; 6]; 3] = std::array::from_fn(|_| {
            std::array::from_fn(|i| if i < 3 { [0.9, 2.6, 7.0][i] * rng.range(0.6, 1.2) } else { rng.range(0.0, 6.3) })
        });
        let millimetres = [4.0, 0.8, 0.12];
        let sway = |t: f64, axis: usize| -> f64 {
            let a = &axes[axis];
            (0..3).map(|i| self.shake * millimetres[i] * 1e-3 * (2.0 * PI * a[i] * t + a[i + 3]).sin()).sum()
        };
        let sinc = Sinc::new(32, 256, 1.0, 7.0);
        let back = sinc.reach_back();
        let lead = (SAMPLE_RATE * rng.range(0.15, 0.4)) as usize;
        let total = lead + x.len() + (0.3 * SAMPLE_RATE) as usize;
        let clock = 1.0 + self.drift_ppm * 1e-6;
        // Samples of path change per metre moved, tabulated every millisecond.
        let hand: Vec<[f64; 3]> = (0..total / 48 + 2)
            .map(|i| std::array::from_fn(|a| sway(i as f64 / 1000.0, a) / SPEED_OF_SOUND * SAMPLE_RATE))
            .collect();
        let mut y = vec![0.0f32; total];
        for path in &paths {
            let heard = convolve(&x, &path.taps);
            for (n, y) in y.iter_mut().enumerate() {
                let (i, mix) = (n / 48, (n % 48) as f64 / 48.0);
                let shift: f64 =
                    (0..3).map(|a| path.from[a] * (hand[i][a] + mix * (hand[i + 1][a] - hand[i][a]))).sum();
                let pos = (n as f64 - lead as f64) * clock + shift;
                let k = pos.floor();
                let at = k as isize - back as isize;
                if at >= 0 && at as usize + sinc.taps() <= heard.len() {
                    *y += sinc.read(&heard[at as usize..], pos - k);
                }
            }
        }

        if let Some(hz) = self.lowpass_hz {
            y = convolve(&y, &lowpass(hz));
        }
        // Direct sound at one metre has the level of the played signal.
        let rms = (sound.iter().map(|v| (v * v) as f64).sum::<f64>() / sound.len().max(1) as f64).sqrt();
        let noise_rms = rms * 10f64.powf((self.noise_db - LEVEL_AT_1M) / 20.0);
        let noise = self.background(&mut rng, y.len());
        for (v, n) in y.iter_mut().zip(noise) {
            *v += n * noise_rms as f32;
        }
        // Scale to a plausible recording level.
        let peak = y.iter().fold(1e-9f32, |m, v| m.max(v.abs()));
        y.iter_mut().for_each(|v| *v *= 0.5 / peak);
        y
    }

    /// Image-source model of the room, at unit gain for one metre. The first
    /// entry is the direct path, the rest are echoes grouped by direction.
    fn impulse_response(&self, rng: &mut Rng) -> Vec<Path> {
        let room = self.room;
        let volume = room[0] * room[1] * room[2];
        let surface = 2.0 * (room[0] * room[1] + room[1] * room[2] + room[0] * room[2]);
        // Eyring's formula, with a factor because box rooms ring longer than it
        // predicts; the test below checks the result against `rt60`.
        let absorbed = 1.0 - (-0.161 * volume / (surface * self.rt60 * 0.7)).exp();
        let reflect = (1.0 - absorbed).sqrt();

        let margin = 0.6;
        let src: [f64; 3] =
            std::array::from_fn(|i| if i == 2 { rng.range(0.75, 1.3) } else { rng.range(margin, room[i] - margin) });
        // Aim the second phone so it stays inside the walls.
        let angle = (room[1] / 2.0 - src[1]).atan2(room[0] / 2.0 - src[0]) + rng.range(-0.5, 0.5);
        let mic = [
            (src[0] + self.distance * angle.cos()).clamp(0.1, room[0] - 0.1),
            (src[1] + self.distance * angle.sin()).clamp(0.1, room[1] - 0.1),
            src[2],
        ];

        let seconds = (1.1 * self.rt60).min(0.45);
        let reach = seconds * SPEED_OF_SOUND;
        let len = (seconds * SAMPLE_RATE) as usize + KERNEL;
        let directions = if self.shake > 0.0 { 20 } else { 1 };
        // Evenly spread directions: a Fibonacci spiral on the sphere.
        let mut paths: Vec<Path> = (0..=directions)
            .map(|i| {
                let z = 1.0 - (2.0 * i as f64 - 1.0) / directions as f64;
                let (r, a) = ((1.0 - z * z).max(0.0).sqrt(), i as f64 * 2.399963);
                Path { from: [r * a.cos(), r * a.sin(), z], taps: vec![0.0; len] }
            })
            .collect();
        let kernels = kernels();

        let span: [i64; 3] = std::array::from_fn(|i| (reach / (2.0 * room[i])).ceil() as i64);
        for i in -span[0]..=span[0] {
            for j in -span[1]..=span[1] {
                for k in -span[2]..=span[2] {
                    for parity in 0..8u32 {
                        let cell = [i, j, k];
                        let mut to = [0.0; 3];
                        let mut bounces = 0;
                        for a in 0..3 {
                            let flip = (parity >> a & 1) as i64;
                            let image = if flip == 1 { -src[a] } else { src[a] } + 2.0 * cell[a] as f64 * room[a];
                            to[a] = image - mic[a];
                            bounces += ((cell[a] - flip).unsigned_abs() + cell[a].unsigned_abs()) as usize;
                        }
                        let d = to.iter().map(|v| v * v).sum::<f64>().sqrt();
                        if d >= reach {
                            continue;
                        }
                        let path = if bounces == 0 {
                            paths[0].from = to.map(|v| v / d);
                            &mut paths[0]
                        } else {
                            let near = |p: &Path| (0..3).map(|a| p.from[a] * to[a]).sum::<f64>();
                            let best = (1..paths.len()).max_by(|&a, &b| near(&paths[a]).total_cmp(&near(&paths[b])));
                            &mut paths[best.unwrap_or(1)]
                        };
                        // Reflections leave the speaker off its axis and arrive weaker.
                        let aim = if bounces == 0 { 1.0 } else { 0.7 };
                        let gain = (aim * reflect.powi(bounces as i32) / d.max(0.02)) as f32;
                        let at = d / SPEED_OF_SOUND * SAMPLE_RATE;
                        let phase = ((at - at.floor()) * PHASES as f64) as usize;
                        let kernel = &kernels[bounces.min(ORDERS - 1) * PHASES + phase];
                        for (s, k) in path.taps[at as usize..].iter_mut().zip(kernel) {
                            *s += gain * k;
                        }
                    }
                }
            }
        }
        paths
    }

    /// Unit-power noise over 1 to 20 kHz.
    fn background(&self, rng: &mut Rng, len: usize) -> Vec<f32> {
        let n = len.next_power_of_two();
        let fft = Fft::new(n);
        let mut f = vec![C32::ZERO; n];
        let mut power = 0.0;
        for (k, v) in f.iter_mut().enumerate().take(n / 2).skip(1) {
            let hz = k as f64 * SAMPLE_RATE / n as f64;
            let shape = match self.noise {
                Noise::Pink => (1000.0 / hz.max(60.0)).sqrt(),
                Noise::Speech => (1000.0 / hz.max(150.0)).sqrt() / (1.0 + (hz / 4000.0).powi(4)).sqrt(),
            };
            *v = C32::new((rng.gauss() * shape) as f32, (rng.gauss() * shape) as f32);
            if (1000.0..20_000.0).contains(&hz) {
                power += 2.0 * shape * shape;
            }
        }
        fft.inverse(&mut f);
        let gain = n as f64 / power.sqrt() / 2f64.sqrt() * 2.0;
        let syllables: Vec<f64> =
            (0..len / 4800 + 2).map(|_| if rng.unit() < 0.45 { 0.15 } else { rng.range(0.7, 2.0) }).collect();
        (0..len)
            .map(|i| {
                let envelope = match self.noise {
                    Noise::Pink => 1.0,
                    Noise::Speech => {
                        let p = i as f64 / 4800.0;
                        let (a, b) = (syllables[p as usize], syllables[p as usize + 1]);
                        a + (b - a) * (0.5 - 0.5 * (PI * p.fract()).cos())
                    }
                };
                (f[i].re as f64 * gain * envelope) as f32
            })
            .collect()
    }
}

/// Two phones in one room, with their apps running, played out in simulated time.
pub struct Conversation {
    pub phones: [Station; 2],
    /// How each hears the other.
    pub scenes: [Scene; 2],
    pub now: f64,
    /// Seconds each phone is deaf after playing a sound.
    pub deaf_for: [f64; 2],
    /// How often per second a busy phone's microphone stumbles: it loses 3 to
    /// 32 ms of sound, or pauses for as long.
    pub stutter: f64,
    /// What each microphone is going to pick up from now on.
    ears: [VecDeque<f32>; 2],
    /// When the sound each is playing ends.
    playing: [Option<f64>; 2],
    deaf_until: [f64; 2],
    rng: Rng,
    /// Seconds each phone spent playing.
    pub talked: [f64; 2],
}

impl Conversation {
    pub fn new(scene: Scene) -> Self {
        let back = Scene { seed: scene.seed ^ 0xBAC4, drift_ppm: -scene.drift_ppm, ..scene.clone() };
        Conversation {
            phones: [Station::new(scene.seed * 2), Station::new(scene.seed * 2 + 1)],
            rng: Rng::new(scene.seed ^ 0x70CC),
            scenes: [back, scene],
            now: 0.0,
            deaf_for: [0.0; 2],
            stutter: 0.0,
            ears: Default::default(),
            playing: [None; 2],
            deaf_until: [0.0; 2],
            talked: [0.0; 2],
        }
    }

    /// Cut off what a phone is playing. What is already in the air stays.
    pub fn hush(&mut self, who: usize) {
        if self.playing[who].take().is_some() {
            self.ears[1 - who].truncate((0.05 * SAMPLE_RATE) as usize);
            self.phones[who].played(self.now);
        }
    }

    /// Cover a phone's microphone for as long as it says in `deaf_for`.
    pub fn make_deaf(&mut self, who: usize) {
        self.deaf_until[who] = self.now + self.deaf_for[who];
    }

    /// Let 20 ms pass and collect what happened on each phone.
    pub fn step(&mut self) -> [Vec<Event>; 2] {
        const STEP: usize = 960;
        self.now += STEP as f64 / SAMPLE_RATE;
        std::array::from_fn(|me| {
            let mut heard: Vec<f32> =
                (0..STEP).map(|_| self.ears[me].pop_front().unwrap_or(0.0) + self.rng.gauss() as f32 * 1e-4).collect();
            if self.stutter > 0.0 && self.rng.unit() < self.stutter * STEP as f64 / SAMPLE_RATE {
                let length = 128 * (1 + self.rng.below(12) as usize);
                let at = self.rng.below(STEP as u32) as usize;
                if self.rng.below(2) == 0 {
                    heard.splice(at..at, vec![0.0; length]);
                } else {
                    // The rest of it is missing from what comes next.
                    let now = length.min(STEP - at);
                    heard.drain(at..at + now);
                    let later = (length - now).min(self.ears[me].len());
                    self.ears[me].drain(..later);
                }
            }
            if self.playing[me].is_some_and(|end| self.now >= end) {
                self.playing[me] = None;
                self.deaf_until[me] = self.now + self.deaf_for[me];
                self.phones[me].played(self.now);
            }
            if self.playing[me].is_none() && self.now >= self.deaf_until[me] {
                self.phones[me].hear(&heard, self.now);
            }
            if let Some(sound) = self.phones[me].tick(self.now) {
                let seconds = sound.len() as f64 / SAMPLE_RATE;
                self.talked[me] += seconds;
                self.playing[me] = Some(self.now + seconds + 0.03);
                // The scene starts with a moment of silence, which stands for
                // the delay that phones add on the way out and in.
                let scene = &mut self.scenes[1 - me];
                scene.moment += 1;
                let ear = &mut self.ears[1 - me];
                for (i, v) in scene.transmit(&sound).into_iter().enumerate() {
                    match ear.get_mut(i) {
                        Some(e) => *e += v,
                        None => ear.push_back(v),
                    }
                }
            }
            std::iter::from_fn(|| self.phones[me].poll()).collect()
        })
    }
}

struct Path {
    /// Unit vector towards where the sound comes from.
    from: [f64; 3],
    taps: Vec<f32>,
}

const ORDERS: usize = 25;
const PHASES: usize = 32;
const KERNEL: usize = 32;

/// Fractional delays for each number of wall bounces. Air and soft furnishings
/// swallow treble first: per bounce, about 0.4 dB more at 10 kHz and 0.9 dB
/// more at 20 kHz.
fn kernels() -> Vec<[f32; KERNEL]> {
    let sinc = Sinc::new(16, PHASES, 1.0, 5.0);
    let impulse: Vec<f32> = (0..32).map(|i| (i == 15) as u8 as f32).collect();
    let mut out: Vec<[f32; KERNEL]> = (0..PHASES)
        .map(|p| {
            std::array::from_fn(|n| if n < 16 { sinc.read(&impulse[n..], 1.0 - p as f64 / PHASES as f64) } else { 0.0 })
        })
        .collect();
    for order in 1..ORDERS {
        for p in 0..PHASES {
            let mut last = 0.0f32;
            let next = out[(order - 1) * PHASES + p].map(|v| {
                last += 0.947 * (v - last);
                last
            });
            out.push(next);
        }
    }
    out
}

/// Minimum-phase response of a small speaker or microphone.
fn device_response(rng: &mut Rng, low_from: f64, low_to: f64, ripple_db: f64) -> Vec<f32> {
    const M: usize = 2048;
    let low = rng.range(low_from, low_to);
    let high = rng.range(11_000.0, 17_000.0);
    let steep = rng.range(4.0, 9.0);
    let bumps: Vec<(f64, f64, f64)> =
        (0..9).map(|_| (rng.range(6.3, 9.9), rng.range(0.08, 0.35), rng.gauss() * ripple_db * 0.6)).collect();
    let mut log_mag = vec![C32::ZERO; M];
    for (k, v) in log_mag.iter_mut().enumerate() {
        let hz = (k.min(M - k) as f64 * SAMPLE_RATE / M as f64).max(12.0);
        let mut db = -10.0 * (1.0 + (low / hz).powi(4)).log10();
        db -= 10.0 * (1.0 + (hz / high).powf(steep)).log10();
        for &(at, width, gain) in &bumps {
            db += gain * (-((hz.ln() - at) / width).powi(2)).exp();
        }
        v.re = (db.max(-60.0) * std::f64::consts::LN_10 / 20.0) as f32;
    }
    // Fold the cepstrum to turn a magnitude into its causal response.
    let fft = Fft::new(M);
    fft.inverse(&mut log_mag);
    for (n, c) in log_mag.iter_mut().enumerate() {
        *c = match n {
            0 => *c,
            n if n == M / 2 => *c,
            n if n < M / 2 => c.scale(2.0),
            _ => C32::ZERO,
        };
    }
    fft.forward(&mut log_mag);
    let mut h: Vec<C32> = log_mag.iter().map(|c| C32::cis(c.im as f64).scale(c.re.exp())).collect();
    fft.inverse(&mut h);
    h.iter().take(768).map(|c| c.re).collect()
}

fn lowpass(hz: f64) -> Vec<f32> {
    let half = 48isize;
    let fc = hz / SAMPLE_RATE;
    (-half..=half)
        .map(|n| {
            let t = n as f64;
            let sinc = if n == 0 { 2.0 * fc } else { (2.0 * PI * fc * t).sin() / (PI * t) };
            (sinc * (0.54 + 0.46 * (PI * t / half as f64).cos())) as f32
        })
        .collect()
}

/// Linear convolution by overlap-add.
pub fn convolve(x: &[f32], h: &[f32]) -> Vec<f32> {
    let n = (4 * h.len()).next_power_of_two().max(4096);
    let hop = n - h.len() + 1;
    let fft = Fft::new(n);
    let mut hf: Vec<C32> = h.iter().map(|&v| C32::new(v, 0.0)).collect();
    hf.resize(n, C32::ZERO);
    fft.forward(&mut hf);
    let mut out = vec![0.0f32; x.len() + h.len() - 1];
    // Two blocks per transform, one in each of the real and imaginary parts.
    for (b, pair) in x.chunks(2 * hop).enumerate() {
        let (a, c) = pair.split_at(hop.min(pair.len()));
        let mut f = vec![C32::ZERO; n];
        a.iter().zip(f.iter_mut()).for_each(|(v, f)| f.re = *v);
        c.iter().zip(f.iter_mut()).for_each(|(v, f)| f.im = *v);
        fft.forward(&mut f);
        f.iter_mut().zip(&hf).for_each(|(f, h)| *f = *f * *h);
        fft.inverse(&mut f);
        let at = b * 2 * hop;
        for (i, v) in f.iter().enumerate() {
            if let Some(o) = out.get_mut(at + i) {
                *o += v.re;
            }
            if let Some(o) = out.get_mut(at + hop + i) {
                *o += v.im;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn convolution_matches_the_definition() {
        let mut rng = Rng::new(2);
        let x: Vec<f32> = (0..9000).map(|_| rng.gauss() as f32).collect();
        let h: Vec<f32> = (0..300).map(|_| rng.gauss() as f32).collect();
        let y = convolve(&x, &h);
        for n in [0, 5, 299, 3800, 4000, 7777, y.len() - 1] {
            let want: f32 = (0..h.len()).filter(|&k| n >= k && n - k < x.len()).map(|k| h[k] * x[n - k]).sum();
            assert!((y[n] - want).abs() < 1e-2, "{n}: {} vs {want}", y[n]);
        }
    }

    /// Decay time from the backward-integrated energy, -5 to -25 dB.
    fn measured_rt60(scene: &Scene) -> f64 {
        let paths = scene.impulse_response(&mut Rng::new(scene.seed));
        let mut energy: Vec<f64> =
            (0..paths[0].taps.len()).map(|i| paths.iter().map(|p| p.taps[i]).sum::<f32>().powi(2) as f64).collect();
        for i in (0..energy.len() - 1).rev() {
            energy[i] += energy[i + 1];
        }
        // Measured from where the echoes begin, as the direct sound is so close.
        let start = energy[240];
        let when = |db: f64| energy.iter().skip(240).position(|&e| e < start * 10f64.powf(db / 10.0)).unwrap() as f64;
        (when(-25.0) - when(-5.0)) * 3.0 / SAMPLE_RATE
    }

    #[test]
    fn rooms_ring_for_about_as_long_as_asked() {
        for asked in [0.25, 0.4, 0.55] {
            let mean =
                (0..12).map(|i| measured_rt60(&Scene { rt60: asked, ..Scene::home(1.0, i) })).sum::<f64>() / 12.0;
            println!("asked {asked}, got {mean:.3}");
            assert!((mean / asked - 1.0).abs() < 0.2, "asked {asked}, got {mean:.3}");
        }
    }
}
