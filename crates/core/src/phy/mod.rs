//! The modem: frames of packets to sound and back.
//!
//! A frame on air is
//!
//! ```text
//! | guard | beacon | header symbol(s) | data symbols ... |
//! ```
//!
//! The beacon announces the frame, times it, and measures the room. The
//! header says how the data is packed. Data symbols are OFDM: up to 1632
//! carriers between 0.9 and 20 kHz, grouped in 34 sub-bands that each carry
//! 0, 2, 4, 6 or 8 bits per carrier. Which sub-band carries what is the *tone
//! map*, and the receiving phone picks it to suit the room.

pub mod detect;
pub mod header;
pub mod plan;
pub mod qam;
mod room;
pub mod rx;
mod track;
pub mod tx;

use crate::ldpc::{Rate, INFO_BITS};
use crate::rng::Rng;

/// Internal sample rate. Devices running at other rates are converted.
pub const SAMPLE_RATE: f64 = 48_000.0;
/// Samples in the useful part of a symbol. Long symbols shrug off room echo.
pub const N: usize = 4096;
/// Guard interval that absorbs the early reflections.
pub const GUARD: usize = 320;
pub const SYMBOL: usize = N + GUARD;

pub const BANDS: usize = 34;
pub const BAND_CARRIERS: usize = 48;
pub const FIRST_CARRIER: usize = 80;
pub const CARRIERS: usize = BANDS * BAND_CARRIERS;
/// One carrier in this many is a pilot of known phase.
pub const PILOT_STEP: usize = 16;
const PILOTS_PER_BAND: usize = BAND_CARRIERS / PILOT_STEP;
pub const DATA_PER_BAND: usize = BAND_CARRIERS - PILOTS_PER_BAND;

/// Bytes in a packet as the transfer layer sees it: the codeword minus its CRC-32.
pub const PACKET: usize = INFO_BITS / 8 - 4;

/// Where in the spectrum a frame announces itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    /// 0.9 to 20 kHz: fast, sounds like a burst of digital rain.
    Audible,
    /// 17.8 to 20 kHz: slow, out of most adults' hearing.
    Silent,
}

impl Channel {
    pub const ALL: [Channel; 2] = [Channel::Audible, Channel::Silent];

    /// Sub-bands the beacon covers.
    pub fn beacon_bands(self) -> std::ops::Range<usize> {
        match self {
            Channel::Audible => 0..BANDS,
            Channel::Silent => 30..BANDS,
        }
    }

    /// Sub-bands the header uses.
    pub fn header_bands(self) -> std::ops::Range<usize> {
        match self {
            Channel::Audible => 0..BANDS,
            Channel::Silent => 30..BANDS,
        }
    }

    pub fn header_symbols(self) -> usize {
        match self {
            Channel::Audible => 1,
            Channel::Silent => 4,
        }
    }
}

/// Bits per carrier for each sub-band: 0, 2, 4, 6 or 8.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ToneMap(pub [u8; BANDS]);

impl ToneMap {
    pub const EMPTY: ToneMap = ToneMap([0; BANDS]);

    pub fn uniform(bands: std::ops::Range<usize>, bits: u8) -> Self {
        let mut m = ToneMap::EMPTY;
        m.0[bands].fill(bits);
        m
    }

    /// Coded bits one symbol carries.
    pub fn bits_per_symbol(&self) -> usize {
        self.0.iter().map(|&b| b as usize * DATA_PER_BAND).sum()
    }

    pub fn active_carriers(&self) -> usize {
        self.0.iter().filter(|&&b| b > 0).count() * BAND_CARRIERS
    }

    /// Amplitude of each carrier so that every symbol has unit power.
    pub fn amplitude(&self) -> f32 {
        1.0 / (self.active_carriers().max(1) as f32).sqrt()
    }

    /// Five levels per sub-band, packed as one base-5 number.
    fn to_code(self) -> u128 {
        self.0.iter().fold(0, |c, &b| c * 5 + (b / 2) as u128)
    }

    fn from_code(mut code: u128) -> Option<Self> {
        let mut m = ToneMap::EMPTY;
        for b in m.0.iter_mut().rev() {
            *b = (code % 5) as u8 * 2;
            code /= 5;
        }
        (code == 0).then_some(m)
    }
}

impl std::fmt::Debug for ToneMap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b}"))
    }
}

/// How packets become bits on carriers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Coding {
    pub map: ToneMap,
    pub rate: Rate,
    /// Times every coded bit is sent: 1, 2, 4 or 8.
    pub repeat: u8,
}

impl Coding {
    /// Transmitted bits per packet.
    pub fn packet_bits(&self) -> usize {
        self.rate.coded_bits() * self.repeat as usize
    }

    /// Data symbols needed for `packets` packets.
    pub fn symbols(&self, packets: usize) -> usize {
        (packets * self.packet_bits()).div_ceil(self.map.bits_per_symbol())
    }

    /// Payload bytes per second of data symbols, ignoring beacon and header.
    pub fn bytes_per_second(&self) -> f64 {
        let packets = self.map.bits_per_symbol() as f64 / self.packet_bits() as f64;
        packets * PACKET as f64 * SAMPLE_RATE / SYMBOL as f64
    }

    /// Packets whose bits are shuffled together, so that a click or a dead
    /// carrier costs each of them a little instead of one of them everything.
    fn groups(&self, packets: usize) -> Vec<usize> {
        const SPAN: f64 = 7.0;
        let per_group = (SPAN * self.map.bits_per_symbol() as f64 / self.packet_bits() as f64).max(1.0);
        let n = ((packets as f64 / per_group).round() as usize).clamp(1, packets.max(1));
        (0..n).map(|i| packets / n + (i < packets % n) as usize).collect()
    }
}

/// Seconds a frame of `symbols` data symbols takes on air.
pub fn frame_seconds(channel: Channel, symbols: usize) -> f64 {
    ((1 + channel.header_symbols() + symbols) * SYMBOL) as f64 / SAMPLE_RATE
}

/// Whether a carrier of this symbol is a pilot. They walk, so that every
/// carrier is one in turn, and each sub-band has them in other places: an even
/// comb would look much the same after a jump of a sixteenth of a symbol.
#[inline]
fn is_pilot(symbol: usize, carrier: usize) -> bool {
    (carrier + 7 * (carrier / BAND_CARRIERS)) % PILOT_STEP == (symbol * 5 + 3) % PILOT_STEP
}

/// Known QPSK value on every carrier of a symbol; pilots read their slot.
fn pilot_quadrants(symbol: usize) -> [u8; CARRIERS] {
    let mut rng = Rng::new(0x5ED0_0001 ^ ((symbol as u64) << 32));
    std::array::from_fn(|_| (rng.next_u32() >> 30) as u8)
}

/// Carriers the beacon leaves silent, to show what noise is there.
#[inline]
fn is_gap(carrier: usize) -> bool {
    carrier % 8 == 4
}

/// Whitening bits, so that a file full of zeros still looks like noise on air.
fn scramble(bits: &mut [u8], packet: u32) {
    let mut rng = Rng::new(0x5C4A_3B1E ^ ((packet as u64) << 20));
    for chunk in bits.chunks_mut(32) {
        let w = rng.next_u32();
        for (i, b) in chunk.iter_mut().enumerate() {
            *b ^= (w >> i & 1) as u8;
        }
    }
}

fn interleaver(len: usize) -> Vec<u32> {
    Rng::new(0x1A7E_12EA ^ len as u64).permutation(len)
}

fn bytes_to_bits(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().flat_map(|b| (0..8).rev().map(move |i| b >> i & 1)).collect()
}

fn bits_to_bytes(bits: &[u8]) -> Vec<u8> {
    bits.chunks_exact(8).map(|c| c.iter().fold(0, |a, b| a << 1 | b)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tone_maps_survive_packing() {
        let mut rng = Rng::new(4);
        for _ in 0..50 {
            let m = ToneMap(std::array::from_fn(|_| rng.below(5) as u8 * 2));
            assert_eq!(ToneMap::from_code(m.to_code()), Some(m));
            assert!(m.to_code() < 1 << 79);
        }
        assert_eq!(ToneMap::from_code(5u128.pow(34)), None);
    }

    #[test]
    fn groups_cover_every_packet() {
        let c = Coding { map: ToneMap::uniform(0..20, 4), rate: Rate::ThreeQuarters, repeat: 1 };
        for n in 1..80 {
            assert_eq!(c.groups(n).iter().sum::<usize>(), n);
        }
    }

    #[test]
    fn pilots_visit_every_carrier() {
        for c in 0..CARRIERS {
            assert_eq!((0..PILOT_STEP).filter(|&s| is_pilot(s, c)).count(), 1);
        }
        for band in 0..BANDS {
            let pilots = (0..BAND_CARRIERS).filter(|c| is_pilot(7, band * BAND_CARRIERS + c)).count();
            assert_eq!(pilots, PILOTS_PER_BAND);
        }
    }
}
