//! Any packets will do.
//!
//! The first packets are the content itself, cut in blocks. After those comes
//! an endless supply of repair packets, each a random mix of blocks. It does
//! not matter which packets get lost: as many as there are blocks, whichever
//! they are, rebuild the content. So nobody has to ask for a particular one,
//! and one repair packet can fix different losses on different phones.

use crate::phy::PACKET;
use crate::rng::Rng;
use std::collections::HashMap;
use std::sync::OnceLock;

pub type Block = [u8; PACKET];

/// Content longer than this many blocks is cut in parts that are repaired
/// separately, because the work grows with the square of a part's size.
const PART: usize = 1024;

/// Multiplication table of GF(256), polynomial 0x11D.
fn products() -> &'static [[u8; 256]; 256] {
    static TABLE: OnceLock<Box<[[u8; 256]; 256]>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = Box::new([[0u8; 256]; 256]);
        for a in 0..256u32 {
            for b in 0..256u32 {
                let (mut x, mut y, mut p) = (a, b, 0);
                while y > 0 {
                    p ^= if y & 1 == 1 { x } else { 0 };
                    x = x << 1 ^ if x & 0x80 != 0 { 0x11D } else { 0 };
                    y >>= 1;
                }
                t[a as usize][b as usize] = p as u8;
            }
        }
        t
    })
}

/// `to += from * factor`
fn add(to: &mut [u8], from: &[u8], factor: u8) {
    let row = &products()[factor as usize];
    to.iter_mut().zip(from).for_each(|(t, f)| *t ^= row[*f as usize]);
}

/// How `blocks` blocks are divided in parts.
#[derive(Clone, Copy)]
struct Parts {
    blocks: usize,
    count: usize,
}

impl Parts {
    fn new(blocks: usize) -> Self {
        Parts { blocks, count: blocks.div_ceil(PART).max(1) }
    }

    fn range(&self, part: usize) -> std::ops::Range<usize> {
        self.blocks * part / self.count..self.blocks * (part + 1) / self.count
    }

    /// Part that a repair packet belongs to.
    fn of(&self, index: u32) -> usize {
        (index as usize - self.blocks) % self.count
    }
}

/// The mix in a repair packet: one factor per block of its part.
fn mix(session: u32, index: u32, len: usize) -> Vec<u8> {
    let mut rng = Rng::new((session as u64) << 32 | index as u64);
    let mut out = Vec::with_capacity(len + 8);
    while out.len() < len {
        out.extend_from_slice(&rng.next_u64().to_le_bytes());
    }
    out.truncate(len);
    out
}

pub struct Encoder {
    session: u32,
    blocks: Vec<Block>,
    parts: Parts,
}

impl Encoder {
    pub fn new(session: u32, content: &[u8]) -> Self {
        let blocks: Vec<Block> = content
            .chunks(PACKET)
            .map(|c| {
                let mut b = [0; PACKET];
                b[..c.len()].copy_from_slice(c);
                b
            })
            .collect();
        Encoder { session, parts: Parts::new(blocks.len()), blocks }
    }

    /// Blocks in the content.
    pub fn count(&self) -> usize {
        self.blocks.len()
    }

    pub fn packet(&self, index: u32) -> Block {
        if let Some(b) = self.blocks.get(index as usize) {
            return *b;
        }
        let part = self.parts.range(self.parts.of(index));
        let mut out = [0; PACKET];
        for (b, f) in self.blocks[part.clone()].iter().zip(mix(self.session, index, part.len())) {
            add(&mut out, b, f);
        }
        out
    }
}

pub struct Decoder {
    session: u32,
    parts: Parts,
    blocks: Vec<Option<Block>>,
    /// Unused repair packets of each part.
    repairs: Vec<HashMap<u32, Block>>,
    /// Blocks known in each part.
    known: Vec<usize>,
    /// Highest index seen so far, plus one.
    next: u32,
}

impl Decoder {
    pub fn new(session: u32, blocks: usize) -> Self {
        let parts = Parts::new(blocks);
        Decoder {
            session,
            parts,
            blocks: vec![None; blocks],
            repairs: vec![HashMap::new(); parts.count],
            known: vec![0; parts.count],
            next: 0,
        }
    }

    pub fn count(&self) -> usize {
        self.blocks.len()
    }

    /// Take in a packet. Returns whether it was of any use.
    pub fn add(&mut self, index: u32, data: &Block) -> bool {
        self.next = self.next.max(index + 1);
        let i = index as usize;
        let part = if i < self.blocks.len() {
            if self.blocks[i].is_some() {
                return false;
            }
            self.blocks[i] = Some(*data);
            let part = (0..self.parts.count).find(|&p| self.parts.range(p).contains(&i)).unwrap_or(0);
            self.known[part] += 1;
            part
        } else {
            let part = self.parts.of(index);
            if self.missing(part) == 0 || self.repairs[part].insert(index, *data).is_some() {
                return false;
            }
            part
        };
        if self.missing(part) == 0 {
            self.solve(part);
        }
        true
    }

    /// Packets still needed to complete a part.
    fn missing(&self, part: usize) -> usize {
        let len = self.parts.range(part).len();
        if self.known[part] == len { 0 } else { len.saturating_sub(self.known[part] + self.repairs[part].len()) }
    }

    /// Packets of use so far, at most `count`.
    pub fn have(&self) -> usize {
        self.count() - (0..self.parts.count).map(|p| self.missing(p)).sum::<usize>()
    }

    pub fn complete(&self) -> bool {
        self.known.iter().sum::<usize>() == self.count()
    }

    /// What to ask for next: how many packets, starting at which index.
    pub fn request(&self) -> (u32, u32) {
        if self.complete() {
            return (self.next, 0);
        }
        let blocks = self.count() as u32;
        if self.next < blocks {
            // Not everything was even sent yet; make good any losses at the end.
            return (self.next, (self.count() - self.have()) as u32);
        }
        // Repair packets serve one part after the other.
        let count = self.parts.count as u32;
        let last = (0..self.parts.count)
            .filter(|&p| self.missing(p) > 0)
            .map(|p| {
                let ahead = (p as u32 + count - (self.next - blocks) % count) % count;
                ahead + (self.missing(p) as u32 - 1) * count + 1
            })
            .max();
        (self.next, last.unwrap_or(1))
    }

    /// The first `len` bytes of the content, if they have arrived.
    pub fn start(&self, len: usize) -> Option<Vec<u8>> {
        let blocks = len.div_ceil(PACKET).min(self.count());
        let mut out: Vec<u8> = Vec::with_capacity(blocks * PACKET);
        for b in &self.blocks[..blocks] {
            out.extend_from_slice(b.as_ref()?);
        }
        out.truncate(len);
        Some(out)
    }

    /// Solve for a part's missing blocks, given at least as many repair packets.
    fn solve(&mut self, part: usize) {
        let range = self.parts.range(part);
        let gaps: Vec<usize> = range.clone().filter(|&i| self.blocks[i].is_none()).collect();
        if gaps.is_empty() {
            return;
        }
        // Each repair packet, less what is known, is an equation in the gaps.
        let mut rows: Vec<(u32, Vec<u8>, Block)> = self.repairs[part]
            .iter()
            .map(|(&index, data)| {
                let factors = mix(self.session, index, range.len());
                let mut data = *data;
                for (i, &f) in range.clone().zip(&factors) {
                    if let Some(b) = &self.blocks[i] {
                        add(&mut data, b, f);
                    }
                }
                (index, gaps.iter().map(|&g| factors[g - range.start]).collect(), data)
            })
            .collect();
        rows.sort_by_key(|r| r.0);
        for col in 0..gaps.len() {
            let Some(pivot) = (col..rows.len()).find(|&r| rows[r].1[col] != 0) else {
                // Once in 256 times the equations overlap: drop the one that
                // adds nothing and wait for another.
                if let Some(r) = rows.iter().skip(col).find(|r| r.1.iter().all(|&f| f == 0)).or(rows.last()) {
                    self.repairs[part].remove(&r.0);
                }
                return;
            };
            rows.swap(col, pivot);
            let inverse = (1..=255u8).find(|&i| products()[rows[col].1[col] as usize][i as usize] == 1).unwrap_or(1);
            let (_, mut factors, mut data) = rows[col].clone();
            factors.iter_mut().for_each(|f| *f = products()[inverse as usize][*f as usize]);
            data.iter_mut().for_each(|d| *d = products()[inverse as usize][*d as usize]);
            for (r, row) in rows.iter_mut().enumerate() {
                if r == col {
                    (row.1, row.2) = (factors.clone(), data);
                } else if row.1[col] != 0 {
                    let f = row.1[col];
                    add(&mut row.1[col..], &factors[col..], f);
                    add(&mut row.2, &data, f);
                }
            }
        }
        for (&gap, row) in gaps.iter().zip(&rows) {
            self.blocks[gap] = Some(row.2);
        }
        self.known[part] = range.len();
        self.repairs[part].clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn content(len: usize) -> Vec<u8> {
        let mut rng = Rng::new(len as u64);
        (0..len).map(|_| rng.next_u32() as u8).collect()
    }

    #[test]
    fn any_packets_rebuild_the_content() {
        let mut rng = Rng::new(1);
        for (len, loss) in [(1, 0.5), (176, 0.3), (177, 0.6), (5_000, 0.1), (60_000, 0.4), (60_000, 0.95)] {
            let data = content(len);
            let e = Encoder::new(9, &data);
            let mut d = Decoder::new(9, e.count());
            let (mut index, mut useful) = (0, 0);
            while !d.complete() {
                if rng.unit() > loss {
                    useful += d.add(index, &e.packet(index)) as usize;
                }
                index += 1;
                assert!(index < 100_000);
            }
            assert_eq!(d.start(len).unwrap(), data);
            assert!(useful <= e.count() + 3, "{useful} packets for {} blocks", e.count());
        }
    }

    #[test]
    fn requests_are_just_enough() {
        // Long enough for several parts.
        let data = content(700_000);
        let e = Encoder::new(5, &data);
        let mut d = Decoder::new(5, e.count());
        let mut rng = Rng::new(2);
        let mut rounds = 0;
        while !d.complete() {
            let (first, count) = d.request();
            assert!(count > 0 && count as usize <= e.count() + 8);
            for i in first..first + count {
                if rng.unit() > 0.03 {
                    d.add(i, &e.packet(i));
                }
            }
            rounds += 1;
            assert!(rounds < 9);
        }
        assert_eq!(d.start(data.len()).unwrap(), data);
        assert_eq!(d.request().1, 0);
    }
}
