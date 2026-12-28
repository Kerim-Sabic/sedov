//! Decides how the next frame should be sent, given what the last one
//! revealed: which sub-bands to use, how densely to pack each of them, and
//! how much error correction to add.

use super::rx::Report;
use super::{Channel, Coding, ToneMap, BANDS, BAND_CARRIERS};
use crate::ldpc::Rate;

/// Share of each coded bit that gets through on average, for 2, 4, 6 and 8
/// bits per carrier, from -10 to 40 dB in steps of 2.
static INFORMATION: [[f32; 26]; 4] = [
    [
        0.069, 0.106, 0.161, 0.241, 0.349, 0.486, 0.642, 0.794, 0.912, 0.976, 0.997, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0,
        1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0,
    ],
    [
        0.025, 0.040, 0.063, 0.096, 0.146, 0.215, 0.307, 0.419, 0.543, 0.669, 0.791, 0.895, 0.963, 0.993, 0.999, 1.0,
        1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0,
    ],
    [
        0.015, 0.024, 0.038, 0.059, 0.087, 0.127, 0.179, 0.245, 0.326, 0.420, 0.523, 0.628, 0.731, 0.827, 0.910, 0.967,
        0.993, 0.999, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0,
    ],
    [
        0.011, 0.018, 0.028, 0.042, 0.063, 0.089, 0.126, 0.170, 0.225, 0.289, 0.359, 0.437, 0.520, 0.608, 0.696, 0.780,
        0.858, 0.926, 0.972, 0.994, 0.999, 1.0, 1.0, 1.0, 1.0, 1.0,
    ],
];

fn information(bits: u8, snr: f32) -> f32 {
    let row = &INFORMATION[bits as usize / 2 - 1];
    let at = ((10.0 * snr.max(1e-3).log10() + 10.0) / 2.0).clamp(0.0, 24.99);
    let i = at as usize;
    row[i] + (row[i + 1] - row[i]) * (at - i as f32)
}

/// Share of the bits that must get through for a packet to decode.
fn needed(rate: Rate) -> f32 {
    rate.value() + if rate <= Rate::TwoThirds { 0.093 } else { 0.08 }
}

/// Peaks are clipped to this many dB above the average. Clipping adds noise of
/// its own, which only slow settings can ignore; in return they get loudness.
pub(super) fn crest_db(coding: &Coding) -> f32 {
    match (coding.map.0.iter().max(), coding.repeat, coding.rate) {
        (Some(6 | 8), ..) => 11.0,
        (Some(4), ..) => 10.0,
        (_, 1, Rate::Half) => 7.5,
        (_, 1, _) => 9.0,
        _ => 5.5,
    }
}

/// That noise, relative to the signal.
fn clip_noise(crest: f32) -> f32 {
    match crest {
        c if c < 6.0 => 0.016,
        c if c < 8.0 => 0.004,
        c if c < 9.5 => 0.0008,
        _ => 0.0,
    }
}

/// The fastest coding expected to get through. `used` is how the frame behind
/// `report` was sent, `caution_db` how much more to hold back than usual.
pub fn choose(report: &Report, used: &Coding, channel: Channel, caution_db: f32) -> Coding {
    // Faint signals leave the receiver less to learn from, and dense ones
    // forgive less. Found by simulation.
    let margin = |bits: u8| {
        let usual = match bits {
            2 => 3.6,
            4 => 1.8,
            6 => 1.2,
            _ => 1.3,
        };
        10f32.powf(-(usual + caution_db) / 10.0)
    };
    let clipped = clip_noise(crest_db(used));
    let mut best: Option<(f64, Coding)> = None;
    let mut consider = |coding: Coding| {
        let speed = coding.bytes_per_second();
        if coding.map != ToneMap::EMPTY && best.as_ref().is_none_or(|b| speed > b.0) {
            best = Some((speed, coding));
        }
    };

    for most in [8u8, 6, 4, 2] {
        for rate in Rate::ALL {
            let trial = Coding { map: ToneMap::uniform(channel.beacon_bands(), most), rate, repeat: 1 };
            let quality = Quality::new(report, crest_db(&trial), crest_db(used), clipped, margin(most));
            // Using fewer sub-bands makes each louder, so go round a few times.
            let mut map = trial.map;
            for _ in 0..3 {
                map = quality.fill(&map, channel, most, needed(rate));
            }
            if quality.carries(&map, needed(rate)) {
                consider(Coding { map, rate, repeat: 1 });
            }
        }
    }
    for repeat in [2u8, 4, 8] {
        let trial = Coding { map: ToneMap::uniform(channel.beacon_bands(), 2), rate: Rate::Half, repeat };
        let quality = Quality::new(report, crest_db(&trial), crest_db(used), clipped, margin(2));
        // Leave out the weakest sub-bands one by one; keep what works best.
        let mut order: Vec<usize> = channel.beacon_bands().collect();
        order.sort_by(|&a, &b| quality.strength(b).total_cmp(&quality.strength(a)));
        for count in (3..=order.len()).rev() {
            let mut map = ToneMap::EMPTY;
            order[..count].iter().for_each(|&b| map.0[b] = 2);
            let mean = order[..count].iter().map(|&b| quality.mean(&map, b, 6.0)).sum::<f32>() / count as f32;
            if information(2, mean * repeat as f32) >= needed(Rate::Half) {
                consider(Coding { map, ..trial });
                break;
            }
        }
    }
    best.map_or(safest(channel), |b| b.1)
}

/// For when nothing is known, or nothing else works.
pub fn safest(channel: Channel) -> Coding {
    let bands = match channel {
        Channel::Audible => 0..20,
        Channel::Silent => channel.beacon_bands(),
    };
    Coding { map: ToneMap::uniform(bands, 2), rate: Rate::Half, repeat: 8 }
}

/// One step slower, for when a frame drew no answer at all.
pub fn gentler(coding: &Coding) -> Coding {
    let most = coding.map.0.iter().copied().max().unwrap_or(0);
    let mut c = *coding;
    if most > 2 {
        c.map.0.iter_mut().for_each(|b| *b = (*b).min(most - 2));
    } else if c.rate != Rate::Half {
        c.rate = Rate::Half;
    } else {
        c.repeat = (c.repeat * 2).min(8);
    }
    c
}

/// Predicts each carrier's signal quality.
struct Quality<'a> {
    report: &'a Report,
    /// Background noise changes by this much with the signal's loudness.
    louder: f32,
    /// Signal-dependent error in each sub-band, relative to a unit carrier.
    error: [f32; BANDS],
    margin: f32,
}

impl<'a> Quality<'a> {
    fn new(report: &'a Report, crest: f32, was: f32, clipped: f32, margin: f32) -> Self {
        let error = std::array::from_fn(|b| {
            let power = report.gain[b * BAND_CARRIERS..][..BAND_CARRIERS].iter().sum::<f32>() / BAND_CARRIERS as f32;
            let own = (report.error[b] - clipped).max(0.25 * report.error[b]).max(1e-3);
            (own + clip_noise(crest)) * power
        });
        Quality { report, louder: 10f32.powf((crest - was) / 10.0), error, margin }
    }

    fn snr(&self, power: f32, c: usize) -> f32 {
        let r = self.report;
        self.margin * power * r.gain[c]
            / (r.noise[c] * self.louder + power * self.error[c / BAND_CARRIERS] + 1e-20)
    }

    fn strength(&self, band: usize) -> f32 {
        let span = band * BAND_CARRIERS..(band + 1) * BAND_CARRIERS;
        span.map(|c| self.snr(1e-3, c).min(10.0)).sum()
    }

    /// Average quality of a sub-band's carriers, none counted above `cap`.
    fn mean(&self, map: &ToneMap, band: usize, cap: f32) -> f32 {
        let power = map.amplitude().powi(2);
        let span = band * BAND_CARRIERS..(band + 1) * BAND_CARRIERS;
        span.map(|c| self.snr(power, c).min(cap)).sum::<f32>() / BAND_CARRIERS as f32
    }

    /// Share of a sub-band's bits that gets through at this density.
    fn information(&self, map: &ToneMap, band: usize, bits: u8) -> f32 {
        let power = map.amplitude().powi(2);
        let span = (band * BAND_CARRIERS..(band + 1) * BAND_CARRIERS).step_by(2);
        span.map(|c| information(bits, self.snr(power, c))).sum::<f32>() / (BAND_CARRIERS / 2) as f32
    }

    /// Most bits per symbol whose average share still reaches `needed`. Strong
    /// sub-bands may make up for weak ones, as packets are spread over all.
    /// `now` only serves to tell how loud each carrier will be.
    fn fill(&self, now: &ToneMap, channel: Channel, most: u8, needed: f32) -> ToneMap {
        let options: Vec<(usize, [f32; 4])> = channel
            .beacon_bands()
            .map(|b| (b, std::array::from_fn(|i| self.information(now, b, 2 * i as u8 + 2) - needed)))
            .collect();
        // Price of a missing share, in bits: the higher, the more careful.
        let at_price = |price: f32| -> (ToneMap, f32) {
            let (mut map, mut spare) = (ToneMap::EMPTY, 0.0);
            for (b, over) in &options {
                let worth = |i: usize| (2 * i + 2) as f32 * (1.0 + price * over[i]);
                let i = (0..most as usize / 2).max_by(|&i, &j| worth(i).total_cmp(&worth(j))).unwrap_or(0);
                if worth(i) > 0.0 && over[i] + needed > 0.2 {
                    map.0[*b] = 2 * i as u8 + 2;
                    spare += (2 * i + 2) as f32 * over[i];
                }
            }
            (map, spare)
        };
        let (mut low, mut high) = (0.0f32, 400.0f32);
        if at_price(low).1 >= 0.0 {
            return at_price(low).0;
        }
        for _ in 0..14 {
            let middle = (low + 1.0) * ((high + 1.0) / (low + 1.0)).sqrt() - 1.0;
            if at_price(middle).1 >= 0.0 {
                high = middle;
            } else {
                low = middle;
            }
        }
        at_price(high).0
    }

    fn carries(&self, map: &ToneMap, needed: f32) -> bool {
        let used = (0..BANDS).filter(|&b| map.0[b] > 0);
        let (got, bits) = used.fold((0.0, 0.0), |a, b| {
            let bits = map.0[b] as f32;
            (a.0 + bits * self.information(map, b, map.0[b]), a.1 + bits)
        });
        bits > 0.0 && got / bits >= needed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phy::CARRIERS;

    /// A link with the same quality on every carrier for 34 sub-bands in use.
    fn flat(snr_db: f32, error: f32) -> Report {
        Report {
            gain: vec![1.0; CARRIERS],
            noise: vec![10f32.powf(-snr_db / 10.0) / CARRIERS as f32; CARRIERS],
            error: [error; BANDS],
            snr_db,
            drift_ppm: 0.0,
            packets_ok: 0,
            packets_lost: 0,
            packets_cut: 0,
        }
    }

    #[test]
    fn faster_when_the_link_is_better() {
        let used = Coding { map: ToneMap::uniform(0..BANDS, 2), rate: Rate::Half, repeat: 1 };
        let mut last = 0.0;
        for snr in [-12.0, -6.0, 0.0, 5.0, 10.0, 15.0, 20.0, 25.0, 30.0, 35.0, 40.0] {
            let c = choose(&flat(snr, 0.004), &used, Channel::Audible, 0.0);
            println!("{snr:5.0} dB: {:6.0} B/s  {:?} {:?} x{}", c.bytes_per_second(), c.map, c.rate, c.repeat);
            assert!(c.bytes_per_second() >= last);
            last = c.bytes_per_second();
        }
        assert!(last > 11_000.0);
    }

    #[test]
    fn avoids_dead_and_noisy_bands() {
        let used = Coding { map: ToneMap::uniform(0..BANDS, 2), rate: Rate::Half, repeat: 1 };
        let mut r = flat(25.0, 0.004);
        r.gain[14 * BAND_CARRIERS..].fill(1e-6);
        r.noise[..3 * BAND_CARRIERS].fill(1.0);
        let c = choose(&r, &used, Channel::Audible, 0.0);
        assert!(c.map.0[..3].iter().chain(&c.map.0[14..]).all(|&b| b == 0), "{:?}", c.map);
        assert!(c.map.0[3..14].iter().all(|&b| b >= 4), "{:?}", c.map);
        // The silent channel must stay in its own bands.
        let s = choose(&flat(25.0, 0.004), &used, Channel::Silent, 0.0);
        assert!(s.map.0[..30].iter().all(|&b| b == 0) && s.map.0[30] > 0);
    }
}
