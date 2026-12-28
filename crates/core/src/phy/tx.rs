//! Packets to sound.

use super::header::Header;
use super::plan::crest_db;
use super::{
    bytes_to_bits, interleaver, is_gap, pilot_offset, pilot_quadrants, qam, scramble, Channel, Coding, ToneMap,
    BAND_CARRIERS, CARRIERS, FIRST_CARRIER, GUARD, N, PACKET, PILOT_STEP, SYMBOL,
};
use crate::complex::C32;
use crate::crc::{crc32, crc32_more};
use crate::fft::RealFft;
use crate::ldpc::{Code, Rate};

/// Turns an FFT bin of a unit-power waveform into its carrier's amplitude.
const SCALE: f32 = std::f32::consts::SQRT_2 / N as f32;

/// The symbol that opens every frame. It is known in advance, sounds like a
/// short breath of noise, and has two jobs. Every frequency is present all the
/// time, so one symbol reveals the room's whole echo; and its peaks are low,
/// so it can be played loud.
pub(super) struct Beacon {
    pub carriers: Vec<C32>,
    pub wave: Vec<f32>,
    bands: std::ops::Range<usize>,
}

/// One byte of phase per carrier, chosen so that hardly any peaks are left.
/// Made by `examples/design_beacon.rs`.
static PHASES: &[u8; CARRIERS + 4 * BAND_CARRIERS] = include_bytes!("beacon.bin");

impl Beacon {
    /// Louder than data by this factor.
    const BOOST: f32 = 1.25;

    pub fn new(fft: &RealFft, channel: Channel) -> Self {
        let mut b = Beacon { carriers: vec![C32::ZERO; CARRIERS], wave: Vec::new(), bands: channel.beacon_bands() };
        let (span, amp) = (b.span(), b.power().sqrt());
        let phases = match channel {
            Channel::Audible => &PHASES[..CARRIERS],
            Channel::Silent => &PHASES[CARRIERS..],
        };
        for (c, phase) in span.zip(phases).filter(|(c, _)| !is_gap(*c)) {
            b.carriers[c] = C32::cis(std::f64::consts::TAU * *phase as f64 / 256.0).scale(amp);
        }
        b.wave = synthesize(fft, &b.carriers);
        b
    }

    /// Carriers the beacon spreads over, silent ones included.
    pub fn span(&self) -> std::ops::Range<usize> {
        self.bands.start * BAND_CARRIERS..self.bands.end * BAND_CARRIERS
    }

    /// Power of each carrier that is not silent.
    pub fn power(&self) -> f32 {
        Self::BOOST * Self::BOOST / (self.span().len() as f32 * 7.0 / 8.0)
    }
}

/// Overlap between neighbouring symbols. Abrupt joins would click, and on the
/// silent channel a click is the only thing people could hear.
pub(super) fn fade(channel: Channel) -> usize {
    match channel {
        Channel::Audible => 64,
        Channel::Silent => 192,
    }
}

/// Rising half of the cross-fade.
pub(super) fn ramp(channel: Channel) -> Vec<f32> {
    let n = fade(channel);
    (0..n).map(|i| (std::f32::consts::FRAC_PI_2 * (i as f32 + 0.5) / n as f32).sin().powi(2)).collect()
}

/// Checksum that ties a packet to its place in one particular transfer.
pub(super) fn packet_crc(session: u32, index: u32, data: &[u8]) -> u32 {
    let mut tag = [0u8; 8];
    tag[..4].copy_from_slice(&session.to_be_bytes());
    tag[4..].copy_from_slice(&index.to_be_bytes());
    crc32_more(crc32(&tag), data)
}

/// Bits of `packets` in the order they go on air, padded to whole symbols.
pub(super) struct Packer {
    codes: [Code; 4],
}

impl Packer {
    pub(super) fn new() -> Self {
        Packer { codes: Rate::ALL.map(Code::new) }
    }

    pub(super) fn code(&self, rate: Rate) -> &Code {
        &self.codes[rate.index()]
    }

    /// Codeword for one packet, before interleaving.
    pub(super) fn codeword(&self, coding: &Coding, session: u32, index: u32, data: &[u8; PACKET]) -> Vec<u8> {
        let mut bits = bytes_to_bits(data);
        bits.extend(bytes_to_bits(&packet_crc(session, index, data).to_be_bytes()));
        scramble(&mut bits, index);
        self.code(coding.rate).encode(&bits)
    }

    /// Interleaved bits of one group of codewords.
    pub(super) fn group(coding: &Coding, words: &[Vec<u8>]) -> Vec<u8> {
        let n = coding.rate.coded_bits();
        let len = words.len() * coding.packet_bits();
        // Position p of the group is copy r of bit b of word w.
        interleaver(len)
            .into_iter()
            .map(|p| {
                let p = p as usize;
                words[p / coding.packet_bits()][p % coding.packet_bits() % n]
            })
            .collect()
    }

    fn stream(&self, header: &Header, packets: &[[u8; PACKET]]) -> Vec<u8> {
        let coding = &header.coding;
        let mut out = Vec::new();
        let mut index = header.first;
        let mut rest = packets;
        let mut last = 0;
        for size in coding.groups(packets.len()) {
            let (now, later) = rest.split_at(size);
            let words: Vec<Vec<u8>> = now
                .iter()
                .map(|p| {
                    index += 1;
                    self.codeword(coding, header.session, index - 1, p)
                })
                .collect();
            last = out.len();
            out.extend(Self::group(coding, &words));
            rest = later;
        }
        // Fill the final symbol by repeating the last group from its start.
        let len = out.len() - last;
        let total = coding.symbols(packets.len()) * coding.map.bits_per_symbol();
        for i in 0..total - out.len() {
            out.push(out[last + i % len]);
        }
        out
    }
}

/// Place bits and pilots on the carriers of one symbol.
pub(super) fn fill_symbol(symbol: usize, map: &ToneMap, bits: &[u8]) -> Vec<C32> {
    let amp = map.amplitude();
    let quads = pilot_quadrants(symbol);
    let offset = pilot_offset(symbol);
    let mut spectrum = vec![C32::ZERO; CARRIERS];
    let mut at = 0;
    for (c, slot) in spectrum.iter_mut().enumerate() {
        let b = map.0[c / BAND_CARRIERS] as usize;
        if b == 0 {
            continue;
        }
        *slot = if c % PILOT_STEP == offset {
            pilot(quads[c]).scale(amp)
        } else {
            at += b;
            qam::map(&bits[at - b..at]).scale(amp)
        };
    }
    debug_assert_eq!(at, bits.len());
    spectrum
}

/// Unit-power QPSK pilot.
pub(super) fn pilot(quadrant: u8) -> C32 {
    let s = std::f32::consts::FRAC_1_SQRT_2;
    C32::new(if quadrant & 1 == 0 { s } else { -s }, if quadrant & 2 == 0 { s } else { -s })
}

pub struct Transmitter {
    fft: RealFft,
    packer: Packer,
    beacons: [Beacon; 2],
}

impl Default for Transmitter {
    fn default() -> Self {
        Self::new()
    }
}

impl Transmitter {
    pub fn new() -> Self {
        let fft = RealFft::new(N);
        let beacons = Channel::ALL.map(|c| Beacon::new(&fft, c));
        Transmitter { fft, packer: Packer::new(), beacons }
    }

    /// Sound of one frame at 48 kHz, peaking just under full scale.
    pub fn frame(&self, channel: Channel, header: &Header, packets: &[[u8; PACKET]]) -> Vec<f32> {
        assert_eq!(packets.len(), header.count as usize);
        let header_map = ToneMap::uniform(channel.header_bands(), 2);
        let data_map = header.coding.map;

        let mut symbols: Vec<(Vec<C32>, ToneMap)> = Vec::new();
        for bits in header.encode(channel).chunks_exact(header_map.bits_per_symbol()) {
            symbols.push((fill_symbol(symbols.len(), &header_map, bits), header_map));
        }
        if !packets.is_empty() {
            let stream = self.packer.stream(header, packets);
            for bits in stream.chunks_exact(data_map.bits_per_symbol()) {
                symbols.push((fill_symbol(symbols.len(), &data_map, bits), data_map));
            }
        }

        let crest = if packets.is_empty() { 5.5 } else { crest_db(&header.coding) };
        let ramp = ramp(channel);
        let fade = ramp.len();
        let mut out = vec![0.0f32; (symbols.len() + 1) * SYMBOL + fade];
        let mut lay = |slot: usize, wave: &[f32]| {
            let dst = &mut out[slot * SYMBOL..(slot + 1) * SYMBOL + fade];
            for (i, d) in dst.iter_mut().enumerate() {
                let x = wave[(i + N - GUARD) % N];
                let g = if i < fade {
                    ramp[i]
                } else if i >= SYMBOL {
                    ramp[fade - 1 - (i - SYMBOL)]
                } else {
                    1.0
                };
                *d += x * g;
            }
        };
        lay(0, &self.beacons[channel as usize].wave);
        for (i, (spectrum, map)) in symbols.into_iter().enumerate() {
            lay(i + 1, &self.shape(spectrum, &map, crest));
        }

        // Clipping regrows a little when the splatter is filtered off again.
        let gain = 0.97 / 10f32.powf((crest + 0.8) / 20.0);
        for v in out.iter_mut() {
            *v = (*v * gain).clamp(-1.0, 1.0);
        }
        out
    }

    /// Spectrum to waveform with its peaks tamed: clip, filter, repeat.
    fn shape(&self, mut spectrum: Vec<C32>, map: &ToneMap, crest: f32) -> Vec<f32> {
        let limit = 10f32.powf(crest / 20.0);
        let mut wave = synthesize(&self.fft, &spectrum);
        for _ in 0..3 {
            if wave.iter().all(|v| v.abs() <= limit) {
                break;
            }
            wave.iter_mut().for_each(|v| *v = v.clamp(-limit, limit));
            for (c, (s, v)) in spectrum.iter_mut().zip(analyse(&self.fft, &wave)).enumerate() {
                if map.0[c / BAND_CARRIERS] > 0 {
                    *s = v;
                }
            }
            wave = synthesize(&self.fft, &spectrum);
        }
        wave
    }
}

/// One period of the symbol with the given carriers; unit power in, unit power out.
pub(super) fn synthesize(fft: &RealFft, carriers: &[C32]) -> Vec<f32> {
    let mut f = vec![C32::ZERO; N / 2 + 1];
    f[FIRST_CARRIER..].iter_mut().zip(carriers).for_each(|(f, c)| *f = c.scale(1.0 / SCALE));
    fft.inverse(&f)
}

/// Carrier amplitudes in one window of `N` samples; undoes `synthesize`.
pub(super) fn analyse(fft: &RealFft, window: &[f32]) -> Vec<C32> {
    fft.forward(window)[FIRST_CARRIER..FIRST_CARRIER + CARRIERS].iter().map(|v| v.scale(SCALE)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beacons_are_flat_and_have_low_peaks() {
        let fft = RealFft::new(N);
        for ch in Channel::ALL {
            let b = Beacon::new(&fft, ch);
            let rms = (b.wave.iter().map(|v| v * v).sum::<f32>() / N as f32).sqrt();
            let peak = b.wave.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert!((rms - Beacon::BOOST).abs() < 0.01, "{ch:?} rms {rms}");
            let crest = 20.0 * (peak / rms).log10();
            // A band this narrow is nearly a sine, and sines have 3 dB alone.
            assert!(crest < if ch == Channel::Silent { 5.0 } else { 2.7 }, "{ch:?} crest {crest:.1} dB");
        }
    }
}
