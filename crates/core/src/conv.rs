//! Constraint-length-15, rate-1/6 convolutional code with a soft Viterbi decoder.
//!
//! This is the code NASA flew on Cassini and Mars Pathfinder. It is overkill
//! per bit, which is the point: it guards only the short frame header, and a
//! frame whose header is lost is lost entirely.

const K: usize = 15;
const STATES: usize = 1 << (K - 1);
/// Coded bits per input bit.
pub const EXPANSION: usize = 6;
/// Zero bits appended to bring the encoder back to rest.
pub const TAIL: usize = K - 1;

const POLY: [u32; EXPANSION] = [0o42631, 0o47245, 0o56507, 0o73363, 0o77267, 0o64537];

pub const fn coded_len(info_bits: usize) -> usize {
    (info_bits + TAIL) * EXPANSION
}

#[inline]
fn outputs(reg: u32) -> u8 {
    POLY.iter()
        .enumerate()
        .fold(0, |o, (i, p)| o | (((reg & p).count_ones() & 1) as u8) << i)
}

pub fn encode(info: &[u8]) -> Vec<u8> {
    let mut reg = 0u32;
    let mut out = Vec::with_capacity(coded_len(info.len()));
    for &b in info.iter().chain(&[0; TAIL]) {
        reg = ((reg << 1) | b as u32) & ((1 << K) - 1);
        let o = outputs(reg);
        out.extend((0..EXPANSION).map(|i| (o >> i) & 1));
    }
    out
}

pub struct Viterbi {
    /// Encoder output for each state's 0-branch. The 1-branch of either
    /// predecessor is its complement: every polynomial taps both ends.
    out: Vec<u8>,
}

impl Default for Viterbi {
    fn default() -> Self {
        Self::new()
    }
}

impl Viterbi {
    pub fn new() -> Self {
        debug_assert!(POLY.iter().all(|p| p & 1 == 1 && p >> (K - 1) == 1));
        Viterbi { out: (0..STATES as u32 / 2).map(|s| outputs(s << 1)).collect() }
    }

    /// Positive LLR means 0. Returns the information bits, tail removed.
    pub fn decode(&self, llr: &[f32]) -> Vec<u8> {
        let steps = llr.len() / EXPANSION;
        assert!(steps > TAIL);
        let half = STATES / 2;
        let mut metric = vec![-1e9f32; STATES];
        metric[0] = 0.0;
        let mut next = vec![0.0f32; STATES];
        let mut survivors = vec![0u8; steps * STATES];

        for (t, l) in llr.chunks_exact(EXPANSION).enumerate() {
            // Correlation of the received six soft bits with each output pattern.
            let mut gain = [0.0f32; 1 << EXPANSION];
            for (o, g) in gain.iter_mut().enumerate() {
                *g = (0..EXPANSION).map(|i| if o >> i & 1 == 0 { l[i] } else { -l[i] }).sum();
            }
            let surv = &mut survivors[t * STATES..(t + 1) * STATES];
            let (lo, hi) = metric.split_at(half);
            for s in 0..half {
                // Predecessors s and s+half shift into states 2s and 2s+1.
                let g = gain[self.out[s] as usize];
                let (a, b) = (lo[s] + g, hi[s] - g);
                let (c, d) = (lo[s] - g, hi[s] + g);
                next[2 * s] = a.max(b);
                surv[2 * s] = (b > a) as u8;
                next[2 * s + 1] = c.max(d);
                surv[2 * s + 1] = (d > c) as u8;
            }
            std::mem::swap(&mut metric, &mut next);
        }

        let mut bits = vec![0u8; steps];
        let mut s = 0usize;
        for t in (0..steps).rev() {
            bits[t] = (s & 1) as u8;
            s = (s >> 1) | (survivors[t * STATES + s] as usize) * half;
        }
        bits.truncate(steps - TAIL);
        bits
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    #[test]
    fn free_distance_matches_the_published_code() {
        // Lightest path that leaves the zero state and returns to it.
        let mut best = vec![u32::MAX; STATES];
        let mut queue = std::collections::VecDeque::new();
        let w1 = outputs(1).count_ones();
        best[1] = w1;
        queue.push_back(1usize);
        let mut free = u32::MAX;
        while let Some(s) = queue.pop_front() {
            let w = best[s];
            if w >= free {
                continue;
            }
            for b in 0..2usize {
                let reg = (s << 1 | b) as u32 & ((1 << K) - 1);
                let ns = reg as usize & (STATES - 1);
                let nw = w + outputs(reg).count_ones();
                if ns == 0 {
                    free = free.min(nw);
                } else if nw < best[ns] {
                    best[ns] = nw;
                    queue.push_back(ns);
                }
            }
        }
        assert_eq!(free, 56);
    }

    #[test]
    fn decodes_far_below_the_noise() {
        // Es/N0 = -6 dB per coded bit, i.e. Eb/N0 = 1.8 dB.
        let mut rng = Rng::new(5);
        let v = Viterbi::new();
        let sigma = 10f64.powf(6.0 / 20.0) / 2f64.sqrt();
        for _ in 0..20 {
            let info: Vec<u8> = (0..184).map(|_| (rng.next_u32() & 1) as u8).collect();
            let llr: Vec<f32> = encode(&info)
                .iter()
                .map(|&b| (1.0 - 2.0 * b as f64 + sigma * rng.gauss()) as f32)
                .collect();
            assert_eq!(v.decode(&llr), info);
        }
    }
}
