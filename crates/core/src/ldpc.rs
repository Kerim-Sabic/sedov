//! Quasi-cyclic LDPC codes: the workhorse error correction.
//!
//! Four rates share one information size, 1440 bits. A packet therefore fits
//! any speed, and a transfer can change gear between bursts without re-cutting
//! the file. Shifts come from `examples/design_ldpc.rs`.

/// Information bits per codeword, for every rate.
pub const INFO_BITS: usize = 1440;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rate {
    Half,
    TwoThirds,
    ThreeQuarters,
    FiveSixths,
}

impl Rate {
    pub const ALL: [Rate; 4] = [Rate::Half, Rate::TwoThirds, Rate::ThreeQuarters, Rate::FiveSixths];

    /// Codeword length in bits.
    pub const fn coded_bits(self) -> usize {
        match self {
            Rate::Half => 2880,
            Rate::TwoThirds => 2160,
            Rate::ThreeQuarters => 1920,
            Rate::FiveSixths => 1728,
        }
    }

    pub fn value(self) -> f32 {
        INFO_BITS as f32 / self.coded_bits() as f32
    }

    pub const fn index(self) -> usize {
        self as usize
    }

    pub fn from_index(i: usize) -> Option<Rate> {
        Rate::ALL.get(i).copied()
    }
}

struct Table {
    /// Lifting size.
    z: usize,
    /// Information block columns.
    kb: usize,
    /// Row holding the unshifted entry of the weight-3 parity column.
    mid: usize,
    /// Shift of that column's outer two entries.
    x: usize,
    /// (block column, shift) of the information part, one list per row.
    rows: &'static [&'static [(usize, usize)]],
}

/// Rate 1/2.
static R12: Table = Table {
    z: 120,
    kb: 12,
    mid: 6,
    x: 61,
    rows: &[
        &[(0, 116), (4, 102), (6, 16), (8, 94), (10, 107)],
        &[(0, 52), (2, 48), (4, 62), (8, 23), (9, 97)],
        &[(0, 32), (4, 64), (5, 25), (8, 28), (9, 4)],
        &[(0, 97), (1, 60), (4, 48), (7, 90), (8, 84)],
        &[(0, 98), (3, 104), (4, 67), (7, 86), (8, 49)],
        &[(0, 50), (4, 81), (6, 27), (8, 65), (11, 118)],
        &[(0, 103), (1, 117), (2, 7), (6, 100), (8, 24)],
        &[(0, 81), (4, 5), (5, 117), (8, 87), (10, 83)],
        &[(0, 110), (4, 42), (5, 45), (8, 98), (11, 102)],
        &[(1, 112), (3, 97), (4, 43), (8, 95), (9, 20)],
        &[(0, 62), (1, 40), (3, 93), (4, 27), (10, 102)],
        &[(0, 40), (2, 84), (4, 116), (7, 82), (8, 97), (11, 5)],
    ],
};

/// Rate 2/3.
static R23: Table = Table {
    z: 90,
    kb: 16,
    mid: 4,
    x: 82,
    rows: &[
        &[(0, 56), (1, 55), (2, 20), (3, 23), (4, 31), (11, 23), (13, 27), (14, 23), (15, 40)],
        &[(0, 81), (1, 61), (2, 52), (3, 25), (7, 58), (8, 82), (9, 24), (10, 50), (12, 57)],
        &[(0, 4), (1, 29), (2, 55), (3, 6), (4, 55), (5, 74), (6, 65), (10, 67), (14, 0)],
        &[(0, 26), (1, 76), (2, 56), (3, 79), (4, 13), (9, 44), (10, 83), (12, 42), (13, 55)],
        &[(0, 21), (1, 6), (2, 44), (3, 43), (5, 3), (6, 71), (8, 78), (11, 26)],
        &[(0, 45), (1, 60), (2, 4), (3, 87), (4, 65), (6, 70), (12, 12), (13, 37), (14, 84)],
        &[(0, 23), (1, 14), (2, 55), (3, 13), (4, 7), (5, 20), (7, 69), (11, 71), (15, 32)],
        &[(0, 39), (1, 9), (2, 70), (3, 74), (4, 89), (7, 23), (8, 55), (9, 86), (15, 6)],
    ],
};

/// Rate 3/4.
static R34: Table = Table {
    z: 80,
    kb: 18,
    mid: 3,
    x: 62,
    rows: &[
        &[
            (0, 67),
            (1, 71),
            (2, 41),
            (3, 38),
            (4, 73),
            (5, 35),
            (9, 2),
            (10, 42),
            (11, 63),
            (15, 1),
            (16, 27),
            (17, 27),
        ],
        &[
            (0, 12),
            (1, 54),
            (2, 10),
            (3, 17),
            (4, 24),
            (5, 19),
            (9, 56),
            (10, 77),
            (11, 74),
            (12, 52),
            (13, 0),
            (15, 69),
        ],
        &[(0, 72), (1, 36), (2, 57), (3, 75), (4, 20), (5, 6), (6, 76), (8, 43), (9, 67), (13, 52), (14, 43), (17, 41)],
        &[(0, 15), (1, 63), (2, 16), (3, 27), (4, 55), (5, 60), (6, 11), (7, 47), (8, 65), (12, 1), (16, 29), (17, 26)],
        &[
            (0, 16),
            (1, 23),
            (2, 37),
            (3, 78),
            (4, 57),
            (5, 76),
            (7, 40),
            (8, 73),
            (10, 35),
            (12, 0),
            (14, 55),
            (16, 13),
        ],
        &[(0, 18), (1, 29), (2, 49), (3, 71), (4, 42), (5, 51), (6, 46), (7, 26), (11, 54), (13, 79), (14, 4), (15, 4)],
    ],
};

/// Rate 5/6.
static R56: Table = Table {
    z: 72,
    kb: 20,
    mid: 2,
    x: 5,
    rows: &[
        &[
            (0, 11),
            (1, 64),
            (2, 10),
            (3, 10),
            (4, 68),
            (5, 52),
            (6, 2),
            (7, 70),
            (8, 32),
            (9, 71),
            (10, 13),
            (11, 42),
            (13, 54),
            (14, 2),
            (15, 65),
            (16, 67),
            (17, 56),
            (18, 26),
        ],
        &[
            (0, 17),
            (1, 24),
            (2, 43),
            (3, 47),
            (4, 66),
            (5, 42),
            (6, 44),
            (7, 71),
            (8, 0),
            (9, 46),
            (10, 4),
            (12, 0),
            (14, 70),
            (15, 39),
            (16, 4),
            (17, 35),
            (18, 48),
            (19, 3),
        ],
        &[
            (0, 46),
            (1, 56),
            (2, 26),
            (3, 19),
            (4, 48),
            (5, 1),
            (6, 49),
            (7, 39),
            (8, 59),
            (9, 7),
            (10, 26),
            (11, 23),
            (12, 24),
            (13, 25),
            (15, 67),
            (17, 23),
            (19, 53),
        ],
        &[
            (0, 16),
            (1, 21),
            (2, 33),
            (3, 65),
            (4, 52),
            (5, 50),
            (6, 12),
            (7, 40),
            (8, 26),
            (9, 67),
            (11, 67),
            (12, 56),
            (13, 20),
            (14, 51),
            (16, 56),
            (18, 59),
            (19, 46),
        ],
    ],
};

pub struct Code {
    z: usize,
    kb: usize,
    mid: usize,
    x: usize,
    /// (first variable of the block column, shift), parity part included.
    rows: Vec<Vec<(usize, usize)>>,
    n: usize,
    /// Min-sum overestimates; this pulls it back. Tuned per rate by simulation.
    alpha: f32,
}

pub struct Decoded {
    pub bits: Vec<u8>,
    /// What the decoder makes of each bit, as log-likelihood ratios.
    pub llr: Vec<f32>,
    /// Every parity check is satisfied.
    pub ok: bool,
    pub iterations: usize,
}

impl Code {
    pub fn new(rate: Rate) -> Self {
        let (t, alpha) = match rate {
            Rate::Half => (&R12, 0.78),
            Rate::TwoThirds => (&R23, 0.76),
            Rate::ThreeQuarters => (&R34, 0.76),
            Rate::FiveSixths => (&R56, 0.74),
        };
        let mb = t.rows.len();
        let col = |c: usize| c * t.z;
        let rows = t
            .rows
            .iter()
            .enumerate()
            .map(|(r, info)| {
                let mut row: Vec<(usize, usize)> = info.iter().map(|&(c, s)| (col(c), s)).collect();
                if r == 0 || r == mb - 1 {
                    row.push((col(t.kb), t.x));
                } else if r == t.mid {
                    row.push((col(t.kb), 0));
                }
                if r > 0 {
                    row.push((col(t.kb + r), 0));
                }
                if r < mb - 1 {
                    row.push((col(t.kb + r + 1), 0));
                }
                row
            })
            .collect();
        Code { z: t.z, kb: t.kb, mid: t.mid, x: t.x, rows, n: (t.kb + mb) * t.z, alpha }
    }

    pub fn coded_bits(&self) -> usize {
        self.n
    }

    /// Systematic encoding: the information bits, then parity.
    pub fn encode(&self, info: &[u8]) -> Vec<u8> {
        assert_eq!(info.len(), INFO_BITS);
        let (z, mb) = (self.z, self.rows.len());
        let mut out = info.to_vec();
        out.resize(self.n, 0);

        // What each check sees from the information bits.
        let mut sums = vec![0u8; mb * z];
        for (row, sum) in self.rows.iter().zip(sums.chunks_exact_mut(z)) {
            for &(base, shift) in row.iter().filter(|e| e.0 < self.kb * z) {
                for (i, s) in sum.iter_mut().enumerate() {
                    *s ^= info[base + (i + shift) % z];
                }
            }
        }
        // Adding every row cancels all parity but the first block.
        let p0: Vec<u8> = (0..z).map(|i| (0..mb).fold(0, |a, r| a ^ sums[r * z + i])).collect();
        let at = self.kb * z;
        out[at..at + z].copy_from_slice(&p0);
        // The rest follows down the dual diagonal.
        let mut prev = vec![0u8; z];
        for r in 0..mb - 1 {
            for i in 0..z {
                let mut b = sums[r * z + i] ^ prev[i];
                if r == 0 {
                    b ^= p0[(i + self.x) % z];
                } else if r == self.mid {
                    b ^= p0[i];
                }
                prev[i] = b;
            }
            let at = (self.kb + 1 + r) * z;
            out[at..at + z].copy_from_slice(&prev);
        }
        out
    }

    /// Layered normalised min-sum. Positive LLR means 0.
    pub fn decode(&self, llr: &[f32], max_iterations: usize) -> Decoded {
        assert_eq!(llr.len(), self.n);
        let z = self.z;
        let mut l = llr.to_vec();
        let mut msgs: Vec<Vec<f32>> = self.rows.iter().map(|r| vec![0.0; r.len() * z]).collect();
        let mut q = vec![0.0f32; 24 * z];
        let (mut min1, mut min2) = (vec![0.0f32; z], vec![0.0f32; z]);
        let (mut arg, mut neg) = (vec![0u32; z], vec![0u32; z]);

        for it in 1..=max_iterations {
            for (row, msg) in self.rows.iter().zip(msgs.iter_mut()) {
                min1.fill(f32::MAX);
                min2.fill(f32::MAX);
                neg.fill(0);
                for (e, &(base, shift)) in row.iter().enumerate() {
                    let r = &msg[e * z..(e + 1) * z];
                    let q = &mut q[e * z..(e + 1) * z];
                    let (tail, head) = l[base..base + z].split_at(shift);
                    for (q, (&v, &r)) in q.iter_mut().zip(head.iter().chain(tail).zip(r)) {
                        *q = v - r;
                    }
                    for i in 0..z {
                        let a = q[i].abs();
                        neg[i] ^= q[i].to_bits() & 0x8000_0000;
                        if a < min1[i] {
                            min2[i] = min1[i];
                            min1[i] = a;
                            arg[i] = e as u32;
                        } else if a < min2[i] {
                            min2[i] = a;
                        }
                    }
                }
                for (e, &(base, shift)) in row.iter().enumerate() {
                    let r = &mut msg[e * z..(e + 1) * z];
                    let q = &q[e * z..(e + 1) * z];
                    for i in 0..z {
                        let m = if arg[i] == e as u32 { min2[i] } else { min1[i] };
                        let sign = neg[i] ^ (q[i].to_bits() & 0x8000_0000);
                        r[i] = f32::from_bits((m * self.alpha).to_bits() | sign);
                    }
                    let (tail, head) = l[base..base + z].split_at_mut(shift);
                    for (v, (&q, &r)) in head.iter_mut().chain(tail).zip(q.iter().zip(r.iter())) {
                        *v = q + r;
                    }
                }
            }
            let ok = self.satisfied(&l);
            if ok || it == max_iterations {
                return Decoded { bits: l.iter().map(|&v| (v < 0.0) as u8).collect(), llr: l, ok, iterations: it };
            }
        }
        unreachable!("max_iterations is at least 1")
    }

    fn satisfied(&self, l: &[f32]) -> bool {
        let z = self.z;
        let mut syn = vec![0u32; z];
        self.rows.iter().all(|row| {
            syn.fill(0);
            for &(base, shift) in row {
                let (tail, head) = l[base..base + z].split_at(shift);
                for (s, v) in syn.iter_mut().zip(head.iter().chain(tail)) {
                    *s ^= (*v < 0.0) as u32;
                }
            }
            syn.iter().all(|&s| s == 0)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn random_info(rng: &mut Rng) -> Vec<u8> {
        (0..INFO_BITS).map(|_| (rng.next_u32() & 1) as u8).collect()
    }

    #[test]
    fn codewords_satisfy_every_check() {
        let mut rng = Rng::new(1);
        for rate in Rate::ALL {
            let code = Code::new(rate);
            assert_eq!(code.coded_bits(), rate.coded_bits());
            let info = random_info(&mut rng);
            let cw = code.encode(&info);
            assert_eq!(cw[..INFO_BITS], info[..]);
            let l: Vec<f32> = cw.iter().map(|&b| 1.0 - 2.0 * b as f32).collect();
            assert!(code.satisfied(&l), "{rate:?}");
        }
    }

    #[test]
    fn corrects_noise_near_the_design_point() {
        // Es/N0 a little above each code's threshold on QPSK.
        for (rate, snr_db) in
            [(Rate::Half, 2.0), (Rate::TwoThirds, 4.2), (Rate::ThreeQuarters, 5.4), (Rate::FiveSixths, 6.8)]
        {
            let code = Code::new(rate);
            let mut rng = Rng::new(7);
            let sigma = 10f64.powf(-snr_db / 20.0);
            for _ in 0..20 {
                let info = random_info(&mut rng);
                let llr: Vec<f32> = code
                    .encode(&info)
                    .iter()
                    .map(|&b| {
                        let y = 1.0 - 2.0 * b as f64 + sigma * rng.gauss();
                        (2.0 * y / (sigma * sigma)) as f32
                    })
                    .collect();
                let d = code.decode(&llr, 50);
                assert!(d.ok && d.bits[..INFO_BITS] == info[..], "{rate:?}");
            }
        }
    }

    #[test]
    fn hopeless_input_is_reported_not_hidden() {
        let mut rng = Rng::new(3);
        let code = Code::new(Rate::Half);
        let llr: Vec<f32> = (0..code.coded_bits()).map(|_| rng.gauss() as f32).collect();
        assert!(!code.decode(&llr, 20).ok);
    }
}
