//! A live model of the room between two phones.
//!
//! OFDM shrugs off echoes shorter than its guard interval. In a living room
//! most of the echo energy arrives later than that, smearing every symbol
//! into the next, and that smear, not noise, is what limits an acoustic link.
//! So the receiver keeps an estimate of the room's impulse response, 85 ms of
//! it, works out what the smear must have been, and takes it away. What is
//! left behaves as if the walls were much further apart.
//!
//! The estimate is Bayesian: each tap has an expected value and a variance,
//! and every symbol whose content is known, or well guessed, narrows both.

use super::tx::{analyse, synthesize, Beacon};
use super::{is_gap, CARRIERS, FIRST_CARRIER, GUARD, N};
use crate::complex::C32;
use crate::fft::RealFft;

/// Where in the window the first sound to arrive is kept. The margin holds
/// the filters' pre-ringing and what timing errors remain.
pub(super) const LEAD: usize = 40;

pub(super) struct Ffts {
    pub one: RealFft,
    /// Twice the symbol length, for linear convolution.
    pub two: RealFft,
}

impl Ffts {
    pub fn new() -> Self {
        Ffts { one: RealFft::new(N), two: RealFft::new(2 * N) }
    }
}

/// What was on air while one window was recorded: the window itself and the
/// symbol length before it, since echoes reach that far back.
pub(super) struct OnAir(Vec<C32>);

impl OnAir {
    /// `ramp` is the cross-fade between the two symbols.
    pub fn new(ffts: &Ffts, previous: &[f32], current: &[f32], ramp: &[f32]) -> Self {
        let turn = N - GUARD;
        let x: Vec<f32> = (0..2 * N)
            .map(|i| match i {
                _ if i < turn => previous[i + GUARD],
                _ if i < turn + ramp.len() => {
                    let r = ramp[i - turn];
                    (1.0 - r) * previous[i - turn] + r * current[i]
                }
                _ => current[i % N],
            })
            .collect();
        OnAir(ffts.two.forward(&x))
    }

    /// Mean square of the waveform.
    fn power(&self) -> f32 {
        self.0.iter().map(|v| v.norm_sqr()).sum::<f32>() / (2 * N * N) as f32
    }

    /// The window's carriers if the room's response were `wide`.
    fn through(&self, ffts: &Ffts, wide: &[C32]) -> Vec<C32> {
        let f: Vec<C32> = self.0.iter().zip(wide).map(|(x, h)| *x * *h).collect();
        analyse(&ffts.one, &ffts.two.inverse(&f)[N..])
    }

    /// Transpose of `through`: adds what `carriers` says about the taps to
    /// their spectrum. Only its first `N` samples count.
    fn back(&self, ffts: &Ffts, carriers: &[C32], out: &mut [C32]) {
        let mut z = vec![0.0f32; 2 * N];
        // Analysis is synthesis transposed, up to a factor.
        for (z, v) in z[N..].iter_mut().zip(synthesize(&ffts.one, carriers)) {
            *z = v / N as f32;
        }
        for (o, (z, x)) in out.iter_mut().zip(ffts.two.forward(&z).iter().zip(&self.0)) {
            *o += *z * x.conj();
        }
    }
}

/// One window to learn from.
pub(super) struct Heard<'a> {
    pub air: &'a OnAir,
    pub seen: &'a [C32],
    /// Inverse noise power on each carrier; zero to ignore it.
    pub trust: &'a [f32],
}

#[derive(Clone)]
pub(super) struct Room {
    /// Impulse response, starting at the window's first sample.
    taps: Vec<f32>,
    /// Variance of each tap's error.
    doubt: Vec<f32>,
    /// Transform of `taps`, zero-padded to twice the length.
    wide: Vec<C32>,
    /// What each carrier sees of its own symbol: the echoes in full while the
    /// guard covers them, later ones only for the part that is in time.
    pub h: Vec<C32>,
    /// How much the room changes per symbol, relative to the echoes' power.
    /// Near zero for phones on a table, a few percent for phones in hand.
    pub motion: f32,
}

impl Room {
    /// Measure the room from a beacon that broke a silence. `quiet` is what the
    /// carriers held in that silence. Also returns the noise on each carrier.
    pub fn sound(ffts: &Ffts, beacon: &Beacon, seen: &[C32], quiet: &[C32], ramp: &[f32]) -> (Room, Vec<f32>) {
        let mut room = Room {
            taps: vec![0.0; N],
            doubt: vec![0.0; N],
            wide: vec![C32::ZERO; N + 1],
            h: vec![C32::ZERO; CARRIERS],
            motion: 0.01,
        };
        let air = OnAir::new(ffts, &vec![0.0; N], &beacon.wave, ramp);
        let sent = &beacon.carriers;
        let power = beacon.power();

        // First impression: correlate, and see how the echoes die away.
        let raw: Vec<C32> = seen.iter().zip(sent).map(|(y, x)| (*y * x.conj()).scale(1.0 / power)).collect();
        let look: Vec<f32> =
            synthesize(&ffts.one, &raw).iter().map(|v| v * std::f32::consts::SQRT_2 / N as f32).collect();
        let used = sent.iter().filter(|x| x.norm_sqr() > 0.0).count() as f32;
        let gaps = room.floor(ffts, beacon, &air, seen, quiet);
        let mean = beacon.span().map(|c| gaps[c]).sum::<f32>() / beacon.span().len() as f32;
        room.doubt = profile(&look, 2.0 * used * mean / (power * (N * N) as f32));
        for _ in 0..2 {
            let floor = room.floor(ffts, beacon, &air, seen, quiet);
            room.relearn(ffts, &[Heard { air: &air, seen, trust: &trust(&floor) }], 12);
        }
        let floor = room.floor(ffts, beacon, &air, seen, quiet);
        (room, floor)
    }

    /// Noise on each carrier, zero outside the beacon's bands, going by the
    /// silence before it. Unless that was not so silent: the carriers the
    /// beacon leaves out, less the echoes that leak onto them, set a limit.
    pub fn floor(&self, ffts: &Ffts, beacon: &Beacon, air: &OnAir, seen: &[C32], quiet: &[C32]) -> Vec<f32> {
        let expected = self.expect(ffts, air);
        let span = beacon.span();
        let level = span.clone().map(|c| seen[c].norm_sqr()).sum::<f32>() / span.len() as f32;
        let gaps: Vec<f32> = span.clone().filter(|&c| is_gap(c)).map(|c| (seen[c] - expected[c]).norm_sqr()).collect();
        let before: Vec<f32> =
            quiet[span.clone()].chunks(8).map(|q| q.iter().map(|v| v.norm_sqr()).sum::<f32>() / 8.0).collect();
        let mut floor = vec![0.0; CARRIERS];
        for ((part, a), b) in floor[span].chunks_mut(8).zip(smooth(&gaps, 4)).zip(smooth(&before, 1)) {
            part.fill(b.min(4.0 * a) + 1e-6 * level);
        }
        floor
    }

    /// Start over from several windows at once, which beats learning from one
    /// after the other. Only the echoes' strength at each delay carries over.
    pub fn relearn(&mut self, ffts: &Ffts, heard: &[Heard], passes: usize) {
        let look: Vec<f32> = self.taps.iter().zip(&self.doubt).map(|(t, d)| (t * t + d).sqrt()).collect();
        self.doubt = profile(&look, 0.0);
        self.fit(ffts, heard, &heard.iter().map(|w| self.missed(ffts, w)).collect::<Vec<_>>(), passes, true);
    }

    /// The part of a window the current model does not explain.
    fn missed(&self, ffts: &Ffts, heard: &Heard) -> Vec<C32> {
        heard.seen.iter().zip(self.expect(ffts, heard.air)).map(|(y, e)| *y - e).collect()
    }

    /// Tap at which the first sound arrives.
    pub fn first_arrival(&self) -> usize {
        const RUN: usize = 6;
        let energy: Vec<f32> = self.taps.windows(RUN).take(2 * GUARD).map(|w| w.iter().map(|t| t * t).sum()).collect();
        let peak = energy.iter().copied().fold(0.0, f32::max);
        let quiet = energy[..LEAD].iter().sum::<f32>() / LEAD as f32;
        let enough = (0.02 * peak).max(6.0 * quiet).min(0.7 * peak);
        energy.iter().position(|&e| e >= enough).unwrap_or(0) + RUN - 1
    }

    /// Everything the window holds, if `air` was on air.
    pub fn expect(&self, ffts: &Ffts, air: &OnAir) -> Vec<C32> {
        air.through(ffts, &self.wide)
    }

    /// What late echoes add to the current window: the previous symbol's tail
    /// spilling in, and the carriers disturbing each other because the current
    /// symbol's own late echoes miss the window's beginning.
    pub fn smear(&self, ffts: &Ffts, air: &OnAir, sent: &[C32]) -> Vec<C32> {
        let mut all = self.expect(ffts, air);
        for ((a, h), s) in all.iter_mut().zip(&self.h).zip(sent) {
            *a -= *h * *s;
        }
        all
    }

    /// Update the taps from one more symbol.
    pub fn learn(&mut self, ffts: &Ffts, heard: Heard, passes: usize) {
        let missed = self.missed(ffts, &heard);
        let echoes = profile(&self.taps, 0.0);
        // The model missed by more than noise and its own doubts can explain?
        // Then something has moved.
        let count = heard.trust.iter().filter(|&&t| t > 0.0).count().max(1) as f32;
        let excess = missed.iter().zip(heard.trust).map(|(m, t)| m.norm_sqr() * t).sum::<f32>() / count - 1.0;
        let per_variance = heard.trust.iter().sum::<f32>() / count * heard.air.power() / count;
        let moved = (excess / per_variance - self.doubt.iter().sum::<f32>()) / echoes.iter().sum::<f32>();
        self.motion = (0.6 * self.motion + 0.4 * moved).clamp(1e-4, 0.3);

        self.doubt.iter_mut().zip(&echoes).for_each(|(d, e)| *d += self.motion * e);
        self.fit(ffts, &[heard], &[missed], passes, false);
    }

    /// Bayesian least squares by conjugate gradients, starting from the current
    /// taps. They are also the prior, each uncertain by its `doubt`, or if
    /// `fresh`, the prior is zero with that variance.
    fn fit(&mut self, ffts: &Ffts, heard: &[Heard], missed: &[Vec<C32>], passes: usize, fresh: bool) {
        let spread: Vec<f32> = self.doubt.iter().map(|d| d.sqrt()).collect();
        // Taps are real, so both halves of a complex observation count: factor 2.
        let gather = |y: &[Vec<C32>]| -> Vec<f32> {
            let mut sum = vec![C32::ZERO; N + 1];
            for (w, y) in heard.iter().zip(y) {
                let y: Vec<C32> = y.iter().zip(w.trust).map(|(y, t)| y.scale(2.0 * t)).collect();
                w.air.back(ffts, &y, &mut sum);
            }
            ffts.two.inverse(&sum).iter().zip(&spread).map(|(t, s)| t * s).collect()
        };
        let mut r = gather(missed);
        if fresh {
            r.iter_mut().zip(self.taps.iter().zip(&spread)).for_each(|(r, (t, s))| *r -= t / s);
        }
        // What the windows say about each tap, before they contradict each other.
        let news: f32 = heard.iter().map(|w| w.air.power() * mean_positive(w.trust)).sum();
        // Strong and weak taps differ by orders of magnitude; dividing by the
        // system's diagonal puts them on an equal footing.
        let ease: Vec<f32> = self.doubt.iter().map(|d| 1.0 / (1.0 + 2.0 * news * d)).collect();
        let mut g = vec![0.0f32; N];
        let mut z: Vec<f32> = r.iter().zip(&ease).map(|(r, e)| r * e).collect();
        let mut d = z.clone();
        let mut size = dot(&r, &z);
        let goal = size * 1e-7;
        for _ in 0..passes {
            if size <= goal || size <= 0.0 {
                break;
            }
            let scaled: Vec<f32> = d.iter().zip(&spread).map(|(d, s)| d * s).collect();
            let wide = ffts.two.forward(&scaled);
            let mut a = gather(&heard.iter().map(|w| w.air.through(ffts, &wide)).collect::<Vec<_>>());
            a.iter_mut().zip(&d).for_each(|(a, d)| *a += d);
            let step = size / dot(&d, &a);
            for n in 0..N {
                g[n] += step * d[n];
                r[n] -= step * a[n];
            }
            z.iter_mut().zip(r.iter().zip(&ease)).for_each(|(z, (r, e))| *z = r * e);
            let next = dot(&r, &z);
            let turn = next / size;
            d.iter_mut().zip(&z).for_each(|(d, z)| *d = z + turn * *d);
            size = next;
        }
        for (t, (g, s)) in self.taps.iter_mut().zip(g.iter().zip(&spread)) {
            *t += g * s;
        }
        // One symbol has fewer carriers than the room has taps, so it cannot
        // pin down all of them; count on about a quarter of what it says.
        self.doubt.iter_mut().for_each(|d| *d /= 1.0 + 0.5 * news * *d);
        self.refresh(ffts);
    }

    fn refresh(&mut self, ffts: &Ffts) {
        let own: Vec<f32> =
            self.taps.iter().enumerate().map(|(k, t)| t * (1.0 - k.saturating_sub(GUARD) as f32 / N as f32)).collect();
        self.h = ffts.one.forward(&own)[FIRST_CARRIER..FIRST_CARRIER + CARRIERS].to_vec();
        self.wide = ffts.two.forward(&self.taps);
    }

    pub fn taps(&self) -> &[f32] {
        &self.taps
    }
}

/// Inverse of the noise, where there is a figure for it.
pub(super) fn trust(floor: &[f32]) -> Vec<f32> {
    floor.iter().map(|f| if *f > 0.0 { 1.0 / f } else { 0.0 }).collect()
}

fn mean_positive(x: &[f32]) -> f32 {
    x.iter().sum::<f32>() / x.iter().filter(|&&x| x > 0.0).count().max(1) as f32
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

/// Expected power of each tap: its neighbourhood's average, less the noise.
/// Echoes thin out smoothly, so the neighbourhood grows with the delay.
fn profile(taps: &[f32], noise: f32) -> Vec<f32> {
    let mut sums = Vec::with_capacity(N + 1);
    let mut sum = 0.0f64;
    sums.push(0.0);
    for t in taps {
        sum += (*t as f64).powi(2);
        sums.push(sum);
    }
    let peak = taps.iter().fold(0.0f32, |m, t| m.max(t * t));
    (0..N)
        .map(|n| {
            let half = 4 + n / 6;
            let (a, b) = (n.saturating_sub(half), (n + half + 1).min(N));
            let mean = ((sums[b] - sums[a]) / (b - a) as f64) as f32;
            // Lone strong echoes stick out of their surroundings.
            let own = 0.5 * taps[n] * taps[n];
            (mean.max(own) - noise).max(0.02 * noise).max(1e-9 * peak).max(1e-20)
        })
        .collect()
}

/// Moving average over `half` neighbours on each side.
fn smooth(x: &[f32], half: usize) -> Vec<f32> {
    (0..x.len())
        .map(|i| {
            let w = &x[i.saturating_sub(half)..(i + half + 1).min(x.len())];
            w.iter().sum::<f32>() / w.len() as f32
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::tx::{fill_symbol, ramp};
    use super::super::{Channel, ToneMap, SYMBOL};
    use super::*;
    use crate::rng::Rng;
    use crate::sim::convolve;

    const COUNT: usize = 6;

    struct Setup {
        ffts: Ffts,
        beacon: Beacon,
        taps: Vec<f32>,
        ramp: Vec<f32>,
        /// Carriers and waveforms of the beacon and some symbols, and what
        /// arrives in each one's window.
        sent: Vec<Vec<C32>>,
        waves: Vec<Vec<f32>>,
        seen: Vec<Vec<C32>>,
        quiet: Vec<C32>,
        noise: f32,
    }

    impl Setup {
        /// Direct path plus a dense tail that falls 60 dB in 0.35 s.
        fn new(snr_db: f32) -> Self {
            let ffts = Ffts::new();
            let mut rng = Rng::new(9);
            let mut taps: Vec<f32> = (0..N).map(|n| 0.06 * rng.gauss() as f32 * (-(n as f32) / 2400.0).exp()).collect();
            taps[..LEAD].fill(0.0);
            taps[LEAD] = 1.0;
            let map = ToneMap::uniform(0..34, 4);
            let beacon = Beacon::new(&ffts.one, Channel::Audible);
            let mut sent = vec![beacon.carriers.clone()];
            for s in 1..COUNT {
                let bits: Vec<u8> = (0..map.bits_per_symbol()).map(|_| (rng.next_u32() & 1) as u8).collect();
                sent.push(fill_symbol(s, &map, &bits));
            }
            let waves: Vec<Vec<f32>> = sent.iter().map(|s| synthesize(&ffts.one, s)).collect();
            let ramp = ramp(Channel::Audible);
            let mut air = vec![0.0f32; (COUNT + 1) * SYMBOL];
            for (s, w) in waves.iter().enumerate() {
                for i in 0..SYMBOL + ramp.len() {
                    let g = if i < ramp.len() {
                        ramp[i]
                    } else if i >= SYMBOL {
                        1.0 - ramp[i - SYMBOL]
                    } else {
                        1.0
                    };
                    air[s * SYMBOL + i] += g * w[(i + N - GUARD) % N];
                }
            }
            let mut heard = convolve(&air, &taps);
            let level = heard.iter().map(|v| v * v).sum::<f32>() / heard.len() as f32;
            let sigma = (level * 10f32.powf(-snr_db / 10.0)).sqrt();
            heard.iter_mut().for_each(|v| *v += sigma * rng.gauss() as f32);
            let seen = (0..COUNT).map(|s| analyse(&ffts.one, &heard[s * SYMBOL + GUARD..][..N])).collect();
            let hiss: Vec<f32> = (0..N).map(|_| sigma * rng.gauss() as f32).collect();
            let quiet = analyse(&ffts.one, &hiss);
            let noise = 2.0 * sigma * sigma / N as f32;
            Setup { ffts, beacon, taps, ramp, sent, waves, seen, quiet, noise }
        }

        fn on_air(&self, n: usize) -> OnAir {
            OnAir::new(&self.ffts, &self.waves[n - 1], &self.waves[n], &self.ramp)
        }

        fn truth(&self) -> Room {
            let mut r = Room::sound(&self.ffts, &self.beacon, &self.seen[0], &self.quiet, &self.ramp).0;
            r.taps = self.taps.clone();
            r.refresh(&self.ffts);
            r
        }

        /// Smear in symbol `n`, and what is left of it after the model's say, in dB.
        fn smear_left(&self, room: &Room, n: usize) -> (f32, f32) {
            let sent = &self.sent[n];
            let air = self.on_air(n);
            let truth = self.truth();
            let real = truth.smear(&self.ffts, &air, sent);
            // Errors in `h` count as well.
            let guess = room.expect(&self.ffts, &air);
            let total: f32 = self.seen[n].iter().map(|v| v.norm_sqr()).sum();
            let before: f32 = real.iter().map(|v| v.norm_sqr()).sum();
            let after: f32 = truth.expect(&self.ffts, &air).iter().zip(&guess).map(|(a, b)| (*a - *b).norm_sqr()).sum();
            (10.0 * (before / total).log10(), 10.0 * (after / total).log10())
        }
    }

    #[test]
    fn a_known_room_explains_everything() {
        let s = Setup::new(120.0);
        let truth = s.truth();
        for n in 1..COUNT {
            let expected = truth.expect(&s.ffts, &s.on_air(n));
            let left: f32 = s.seen[n].iter().zip(&expected).map(|(a, b)| (*a - *b).norm_sqr()).sum();
            let all: f32 = s.seen[n].iter().map(|v| v.norm_sqr()).sum();
            assert!(left / all < 1e-8, "{:.1} dB", 10.0 * (left / all).log10());
        }
    }

    #[test]
    fn back_is_the_transpose_of_through() {
        let s = Setup::new(30.0);
        let mut rng = Rng::new(3);
        let taps: Vec<f32> = (0..N).map(|_| rng.gauss() as f32).collect();
        let u: Vec<C32> = (0..CARRIERS).map(|_| C32::new(rng.gauss() as f32, rng.gauss() as f32)).collect();
        let air = s.on_air(2);
        let through = air.through(&s.ffts, &s.ffts.two.forward(&taps));
        let left: f64 = through.iter().zip(&u).map(|(a, b)| (a.re * b.re + a.im * b.im) as f64).sum();
        let mut back = vec![C32::ZERO; N + 1];
        air.back(&s.ffts, &u, &mut back);
        let right: f64 = s.ffts.two.inverse(&back).iter().zip(&taps).map(|(a, b)| (a * b) as f64).sum();
        assert!((left - right).abs() < 1e-3 * left.abs().max(1.0), "{left} vs {right}");
    }

    #[test]
    fn known_symbols_reveal_the_room() {
        for (snr, first, last) in [(30.0, -28.0, -30.0), (15.0, -16.5, -19.0), (5.0, -9.5, -12.0)] {
            let s = Setup::new(snr);
            let (mut room, floor) = Room::sound(&s.ffts, &s.beacon, &s.seen[0], &s.quiet, &s.ramp);
            assert!(room.first_arrival().abs_diff(LEAD) <= 2);
            let mut trace = vec![format!("{:.1}->{:.1}", s.smear_left(&room, 1).0, s.smear_left(&room, 1).1)];
            let flat = vec![1.0 / s.noise; CARRIERS];
            let own = trust(&floor);
            let silence = vec![0.0; N];
            let start = OnAir::new(&s.ffts, &silence, &s.waves[0], &s.ramp);
            room.relearn(
                &s.ffts,
                &[
                    Heard { air: &start, seen: &s.seen[0], trust: &own },
                    Heard { air: &s.on_air(1), seen: &s.seen[1], trust: &own },
                ],
                10,
            );
            for n in 2..COUNT {
                let (_, after) = s.smear_left(&room, n);
                trace.push(format!("{after:.1}"));
                assert!(n > 2 || after < first, "{snr} dB: {after:.1} dB left after two symbols");
                assert!(n < COUNT - 1 || after < last, "{snr} dB: {after:.1} dB left at the end");
                room.learn(&s.ffts, Heard { air: &s.on_air(n), seen: &s.seen[n], trust: &flat }, 8);
            }
            println!("SNR {snr} dB, left unexplained: {}", trace.join("  "));
        }
    }
}
