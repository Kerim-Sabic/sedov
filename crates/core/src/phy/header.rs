//! The frame header: 21 bytes plus a CRC, behind the strongest code we have.

use super::{Channel, Coding, ToneMap, DATA_PER_BAND};
use crate::{conv, crc::crc16, ldpc::Rate};

const BYTES: usize = 23;
const VERSION: u128 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Carries packets.
    Data,
    /// The receiving side's answer: how it hears us and what it still needs.
    Reply,
    /// The sender gave up; there is no point in asking for the rest.
    Stop,
}

/// How long after the frame its sender will be ready to listen. Some phones
/// play loud only while the microphone is off, and need time to reopen it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Window {
    /// Nobody is listening.
    None,
    Soon,
    Late,
    Later,
}

impl Window {
    /// Seconds to wait before answering, if there is any point.
    pub fn delay(self) -> Option<f64> {
        match self {
            Window::None => None,
            Window::Soon => Some(0.04),
            Window::Late => Some(0.6),
            Window::Later => Some(1.4),
        }
    }

    /// The window for a phone that needs this long to open its ears.
    pub fn after(seconds: f64) -> Window {
        match seconds {
            s if s <= 0.1 => Window::Soon,
            s if s <= 0.55 => Window::Late,
            _ => Window::Later,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub kind: Kind,
    pub window: Window,
    /// Identifies the content being sent, 24 bits.
    pub session: u32,
    /// Coding of this frame's packets. In a reply: the coding to use next.
    pub coding: Coding,
    /// Index of the first packet. In a reply: the index to go on from.
    pub first: u32,
    /// Packets in this frame, up to 1023.
    pub count: u16,
    /// Packets that make up the content. In a reply: packets still needed.
    pub blocks: u16,
    /// Unused bytes in the last packet. In a reply: signal quality in dB.
    pub pad: u8,
}

struct Writer(Vec<u8>);

impl Writer {
    fn put(&mut self, value: u128, bits: usize) {
        debug_assert!(value < 1 << bits, "{value} needs more than {bits} bits");
        self.0.extend((0..bits).rev().map(|i| (value >> i & 1) as u8));
    }
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take(&mut self, bits: usize) -> u128 {
        let (head, rest) = self.0.split_at(bits);
        self.0 = rest;
        head.iter().fold(0, |a, &b| a << 1 | b as u128)
    }
}

impl Header {
    pub const MAX_INDEX: u32 = (1 << 18) - 1;
    pub const MAX_COUNT: u16 = (1 << 10) - 1;

    fn to_bits(self) -> Vec<u8> {
        let mut w = Writer(Vec::with_capacity(BYTES * 8));
        w.put(VERSION, 3);
        w.put(self.kind as u128, 3);
        w.put(self.window as u128, 2);
        w.put(self.coding.rate.index() as u128, 2);
        w.put(self.coding.repeat.trailing_zeros() as u128, 2);
        w.put(self.session as u128, 24);
        w.put(self.coding.map.to_code(), 80);
        w.put(self.first as u128, 18);
        w.put(self.count as u128, 10);
        w.put(self.blocks as u128, 16);
        w.put(self.pad as u128, 8);
        let crc = crc16(&super::bits_to_bytes(&w.0));
        w.put(crc as u128, 16);
        debug_assert_eq!(w.0.len(), BYTES * 8);
        w.0
    }

    fn from_bits(bits: &[u8]) -> Option<Header> {
        let bytes = super::bits_to_bytes(bits);
        let (body, crc) = bytes.split_at(BYTES - 2);
        if crc16(body) != u16::from_be_bytes([crc[0], crc[1]]) {
            return None;
        }
        let mut r = Reader(bits);
        if r.take(3) != VERSION {
            return None;
        }
        let kind = [Kind::Data, Kind::Reply, Kind::Stop].get(r.take(3) as usize).copied()?;
        let window = [Window::None, Window::Soon, Window::Late, Window::Later][r.take(2) as usize];
        let rate = Rate::from_index(r.take(2) as usize)?;
        let repeat = 1 << r.take(2);
        let session = r.take(24) as u32;
        let map = ToneMap::from_code(r.take(80))?;
        let h = Header {
            kind,
            window,
            session,
            coding: Coding { map, rate, repeat },
            first: r.take(18) as u32,
            count: r.take(10) as u16,
            blocks: r.take(16) as u16,
            pad: r.take(8) as u8,
        };
        let empty = h.count == 0 || h.blocks == 0 || map == ToneMap::EMPTY;
        (kind != Kind::Data || !empty).then_some(h)
    }

    /// Coded bits filling the header symbols of `channel` exactly.
    pub(super) fn encode(self, channel: Channel) -> Vec<u8> {
        let coded = conv::encode(&self.to_bits());
        let order = super::interleaver(coded.len());
        (0..cells(channel)).map(|i| coded[order[i % coded.len()] as usize]).collect()
    }

    pub(super) fn decode(llr: &[f32], viterbi: &conv::Viterbi) -> Option<Header> {
        let n = conv::coded_len(BYTES * 8);
        let order = super::interleaver(n);
        let mut coded = vec![0.0f32; n];
        for (i, l) in llr.iter().enumerate() {
            coded[order[i % n] as usize] += l;
        }
        Header::from_bits(&viterbi.decode(&coded))
    }
}

/// Coded bits the header occupies: QPSK over the header's sub-bands.
pub(super) fn cells(channel: Channel) -> usize {
    channel.header_symbols() * channel.header_bands().len() * DATA_PER_BAND * 2
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn sample() -> Header {
        Header {
            kind: Kind::Data,
            window: Window::Soon,
            session: 0xABCDEF,
            coding: Coding { map: ToneMap::uniform(2..30, 6), rate: Rate::ThreeQuarters, repeat: 1 },
            first: 70_000,
            count: 330,
            blocks: 600,
            pad: 17,
        }
    }

    #[test]
    fn round_trips_on_both_channels() {
        let v = conv::Viterbi::new();
        for ch in Channel::ALL {
            let llr: Vec<f32> = sample().encode(ch).iter().map(|&b| 1.0 - 2.0 * b as f32).collect();
            assert_eq!(Header::decode(&llr, &v), Some(sample()));
        }
    }

    #[test]
    fn damage_is_noticed() {
        let mut bits = sample().to_bits();
        for i in 0..bits.len() {
            bits[i] ^= 1;
            assert_eq!(Header::from_bits(&bits), None, "bit {i}");
            bits[i] ^= 1;
        }
        assert!(Header::from_bits(&bits).is_some());
    }
}
