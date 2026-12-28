//! Packs text and data tighter than zip does.
//!
//! Bytes that travel by sound are precious, so this spends computing time to
//! save them. Several models predict each bit from what came before it, a
//! small network learns whom to believe, and an arithmetic coder writes down
//! only the surprise. Before it starts, the model reads a page of typical
//! text, so that even a short message meets a model that knows its language.
//!
//! Both phones must arrive at exactly the same predictions, so everything
//! here is integer arithmetic.

/// What every model has read before it starts. Part of the format.
static PRIMER: &[u8] = include_bytes!("primer.txt");

/// Probability from log-odds. Odds are in 1/256ths, probabilities in 1/4096ths.
pub(crate) fn squash(x: i32) -> i32 {
    const T: [i32; 33] = [
        1, 2, 3, 6, 10, 16, 27, 45, 73, 120, 194, 310, 488, 747, 1101, 1546, 2047, 2549, 2994, 3348, 3607, 3785, 3901,
        3975, 4022, 4050, 4068, 4079, 4085, 4089, 4092, 4093, 4094,
    ];
    if x > 2047 {
        return 4095;
    }
    if x < -2047 {
        return 1;
    }
    let (i, f) = (((x + 2048) >> 7) as usize, x & 127);
    (T[i] * (128 - f) + T[i + 1] * f + 64) >> 7
}

/// Log-odds from a probability: the inverse of `squash`, as a table.
pub(crate) fn stretch_table() -> Vec<i16> {
    let mut t = vec![0i16; 4096];
    let mut at = 0;
    for x in -2047..=2047 {
        for slot in &mut t[at..=squash(x) as usize] {
            *slot = x as i16;
        }
        at = at.max(squash(x) as usize + 1);
    }
    t[at..].fill(2047);
    t
}

/// Learns to weigh predictions. One row of weights per situation.
pub(crate) struct Mixer {
    inputs: Vec<i32>,
    weights: Vec<i32>,
    row: usize,
    rate: i32,
    pub odds: i32,
    p: i32,
}

impl Mixer {
    /// `rate` is how fast it learns, `weight` where it starts, in 1/65536ths.
    pub fn new(inputs: usize, rows: usize, rate: i32, weight: i32) -> Self {
        Mixer {
            inputs: Vec::with_capacity(inputs),
            weights: vec![weight; inputs * rows],
            row: 0,
            rate,
            odds: 0,
            p: 2048,
        }
    }

    #[inline]
    pub fn add(&mut self, odds: i32) {
        self.inputs.push(odds);
    }

    pub fn mix(&mut self, row: usize) -> i32 {
        self.row = row * self.inputs.len();
        let w = &self.weights[self.row..self.row + self.inputs.len()];
        let sum: i64 = w.iter().zip(&self.inputs).map(|(&w, &x)| w as i64 * x as i64).sum();
        self.odds = (sum >> 16).clamp(-2047, 2047) as i32;
        self.p = squash(self.odds);
        self.p
    }

    pub fn learn(&mut self, bit: u32) {
        let miss = (((bit as i32) << 12) - self.p) * self.rate;
        let w = &mut self.weights[self.row..self.row + self.inputs.len()];
        for (w, &x) in w.iter_mut().zip(&self.inputs) {
            *w += (x * miss + (1 << 13)) >> 14;
        }
        self.inputs.clear();
    }
}

/// Corrects a prediction by what happened when it was made before.
pub(crate) struct Refiner {
    table: Vec<u16>,
    at: usize,
}

impl Refiner {
    pub fn new(contexts: usize) -> Self {
        let row = (0..33).map(|i| (squash((i - 16) * 128) * 16) as u16);
        Refiner { table: (0..contexts).flat_map(|_| row.clone()).collect(), at: 0 }
    }

    pub fn refine(&mut self, odds: i32, context: usize) -> i32 {
        let x = odds + 2048;
        let (i, f) = ((x >> 7) as usize, x & 127);
        let row = context * 33;
        self.at = row + i + (f >> 6) as usize;
        (self.table[row + i] as i32 * (128 - f) + self.table[row + i + 1] as i32 * f) >> 11
    }

    pub fn learn(&mut self, bit: u32) {
        let t = &mut self.table[self.at];
        let goal = if bit == 1 { 65535 } else { 0 };
        *t = (*t as i32 + ((goal - *t as i32) >> 6)) as u16;
    }
}

/// Arithmetic coder, writing side.
#[derive(Default)]
pub(crate) struct Writer {
    low: u32,
    span: u32,
    pub out: Vec<u8>,
}

impl Writer {
    pub fn new() -> Self {
        Writer { low: 0, span: u32::MAX, out: Vec::new() }
    }

    /// `p` is the chance of a 1, in 1/65536ths.
    pub fn put(&mut self, bit: u32, p: u32) {
        let high = self.low + self.span;
        let middle = self.low + ((self.span as u64 * p as u64) >> 16) as u32;
        let (low, high) = if bit == 1 { (self.low, middle) } else { (middle + 1, high) };
        (self.low, self.span) = (low, high - low);
        while (self.low ^ (self.low + self.span)) >> 24 == 0 {
            self.out.push((self.low >> 24) as u8);
            self.low <<= 8;
            self.span = self.span << 8 | 255;
        }
    }

    pub fn finish(mut self) -> Vec<u8> {
        // Missing bytes are read as zeros, so one that is enough is enough.
        self.out.push((self.low >> 24) as u8 + 1);
        self.out
    }
}

/// Arithmetic coder, reading side.
pub(crate) struct Reader<'a> {
    low: u32,
    span: u32,
    code: u32,
    /// How much larger the code might be if the input went on.
    slack: u32,
    /// Something was read that further input might have changed.
    pub dry: bool,
    input: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    pub fn new(input: &'a [u8]) -> Self {
        let mut r = Reader { low: 0, span: u32::MAX, code: 0, slack: 0, dry: false, input, at: 0 };
        (0..4).for_each(|_| r.shift());
        r
    }

    fn shift(&mut self) {
        let next = self.input.get(self.at);
        self.code = self.code << 8 | next.copied().unwrap_or(0) as u32;
        self.slack = self.slack << 8 | if next.is_none() { 255 } else { 0 };
        self.at += 1;
    }

    pub fn get(&mut self, p: u32) -> u32 {
        let high = self.low + self.span;
        let middle = self.low + ((self.span as u64 * p as u64) >> 16) as u32;
        let bit = (self.code <= middle) as u32;
        self.dry |= bit == 1 && self.code.saturating_add(self.slack) > middle;
        let (low, high) = if bit == 1 { (self.low, middle) } else { (middle + 1, high) };
        (self.low, self.span) = (low, high - low);
        while (self.low ^ (self.low + self.span)) >> 24 == 0 {
            self.low <<= 8;
            self.span = self.span << 8 | 255;
            self.shift();
        }
        bit
    }
}

const ORDERS: usize = 8;

/// Predicts the next bit of a text.
struct Model {
    stretch: Vec<i16>,
    /// One divided by a count plus 1.5, in 1/65536ths.
    pace: [i32; 64],
    seen: Vec<u8>,
    /// Bits of the current byte so far, behind a leading 1.
    partial: u32,
    word: u32,
    last_word: u32,
    contexts: [u32; ORDERS],
    /// Per order: probability (16 bits), check (10), count (6).
    tables: Vec<Vec<u32>>,
    bits: u32,
    slots: [usize; ORDERS],
    /// Where the current text was seen before, and how long it has matched.
    matches: Vec<u32>,
    pointer: usize,
    length: usize,
    /// How often the match model was right, by match length.
    trust: [u16; 64],
    expected: u32,
    mixer: Mixer,
    refine: [Refiner; 2],
    p: u32,
}

impl Model {
    fn new(len: usize) -> Self {
        let bits = (len + PRIMER.len()).ilog2().clamp(13, 18) + 2;
        let mut m = Model {
            stretch: stretch_table(),
            pace: std::array::from_fn(|n| (65536.0 / (n as f64 + 1.6)) as i32),
            seen: Vec::with_capacity(len + PRIMER.len()),
            partial: 1,
            word: 0,
            last_word: 0,
            contexts: [0; ORDERS],
            tables: vec![vec![1 << 31; 1 << bits]; ORDERS],
            bits,
            slots: [0; ORDERS],
            matches: vec![0; 1 << 16],
            pointer: 0,
            length: 0,
            trust: [49152; 64],
            expected: 0,
            mixer: Mixer::new(2 * ORDERS + 2, 3 * 256, 9, 10_000),
            refine: [Refiner::new(256), Refiner::new(1 << 14)],
            p: 32768,
        };
        m.look_up();
        for &byte in PRIMER {
            (0..8).rev().for_each(|i| m.learn(byte as u32 >> i & 1));
        }
        m
    }

    /// Prepare the prediction for the next bit.
    fn look_up(&mut self) {
        let mut sure = 0;
        for i in 0..ORDERS {
            let x = (self.contexts[i] ^ self.partial.wrapping_mul(0x9E37_79B1)).wrapping_mul(0x2545_F491);
            let x = x ^ x >> 15;
            let slot = (x >> (32 - self.bits)) as usize;
            let check = x & 0x3FF;
            let e = &mut self.tables[i][slot];
            if *e >> 6 & 0x3FF != check {
                *e = 1 << 31 | check << 6;
            }
            self.slots[i] = slot;
            let count = (*e & 63) as i32;
            let odds = self.stretch[(*e >> 20) as usize] as i32;
            // A context never seen before has no opinion.
            self.mixer.add(if count == 0 { 0 } else { odds });
            self.mixer.add(((*e >> 20) as i32 - 2048) * count.min(12) / 16);
            sure += (count > 0) as usize * (i > 2) as usize;
        }
        // The match model bets on whatever followed last time.
        let bucket = self.length.min(31) + 32 * (self.length > 0 && self.expected == 1) as usize;
        if self.length > 0 {
            let odds = self.stretch[(self.trust[bucket] >> 4) as usize] as i32;
            let odds = if self.expected == 1 { odds } else { -odds };
            self.mixer.add(odds);
            self.mixer.add(odds * self.length.min(32) as i32 / 32);
        } else {
            self.mixer.add(0);
            self.mixer.add(0);
        }
        let row = match self.length {
            0 if sure < 2 => 0,
            0..=7 => 1,
            _ => 2,
        };
        self.mixer.mix(row * 256 + self.partial as usize);
        let odds = self.mixer.odds;
        let last = self.seen.last().copied().unwrap_or(0) as u32;
        let a = self.refine[0].refine(odds, self.partial as usize);
        let b = self.refine[1].refine(odds, ((last << 8 | self.partial).wrapping_mul(0x9E37_79B1) >> 18) as usize);
        let p = (2 * squash(odds) + a + b) * 4;
        self.p = p.clamp(24, 65536 - 24) as u32;
    }

    fn learn(&mut self, bit: u32) {
        for i in 0..ORDERS {
            let e = &mut self.tables[i][self.slots[i]];
            let (p, count) = ((*e >> 16) as i32, *e & 63);
            let goal = if bit == 1 { 65535 } else { 0 };
            let p = p + (((goal - p) as i64 * self.pace[count as usize] as i64) >> 16) as i32;
            let most = 60;
            *e = (p as u32) << 16 | *e & 0xFFC0 | (count + 1).min(most);
        }
        if self.length > 0 {
            let bucket = self.length.min(31) + 32 * (self.expected == 1) as usize;
            let t = &mut self.trust[bucket];
            let goal = if self.expected == bit { 65535 } else { 0 };
            *t = (*t as i32 + ((goal - *t as i32) >> 5)) as u16;
            if self.expected != bit {
                self.length = 0;
            }
        }
        self.mixer.learn(bit);
        self.refine.iter_mut().for_each(|r| r.learn(bit));

        self.partial = self.partial << 1 | bit;
        if self.partial >= 256 {
            self.next_byte(self.partial as u8);
            self.partial = 1;
        }
        if self.length > 0 {
            let next = self.seen[self.pointer] as u32 | 256;
            self.expected = next >> (7 - self.partial.ilog2()) & 1;
        }
        self.look_up();
    }

    fn next_byte(&mut self, byte: u8) {
        self.seen.push(byte);
        let n = self.seen.len();
        let hash = |bytes: &[u8], salt: u32| {
            bytes.iter().fold(salt, |h, &b| (h ^ b as u32).wrapping_mul(0x0100_0193).rotate_left(5) ^ h >> 13)
        };
        let recent = |k: usize| &self.seen[n.saturating_sub(k)..];
        if byte.is_ascii_alphanumeric() || byte >= 128 {
            self.word = hash(&[byte.to_ascii_lowercase()], self.word | 1);
        } else if self.word != 0 {
            self.last_word = self.word;
            self.word = 0;
        }
        // The column in tables and code: distance from the last line break,
        // and what stood above.
        let line = self.seen.iter().rev().skip(1).take(255).position(|&b| b == b'\n').unwrap_or(255);
        let above = n.checked_sub(line + 2).and_then(|start| {
            let before = self.seen[..start].iter().rev().take(255).position(|&b| b == b'\n').unwrap_or(255);
            self.seen.get((start + line).checked_sub(before + 1)? + 1)
        });
        self.contexts = [
            0,
            hash(recent(1), 1),
            hash(recent(2), 2),
            hash(recent(3), 3),
            hash(recent(4), 4),
            hash(recent(6), 5),
            hash(&self.last_word.to_le_bytes(), self.word.wrapping_add(6)),
            hash(&[above.copied().unwrap_or(0), byte], 7),
        ];

        if self.length > 0 {
            self.pointer += 1;
            self.length = (self.length + 1).min(400);
        }
        let key = (hash(recent(5), 8) >> 16) as usize;
        if self.length == 0 {
            let at = self.matches[key] as usize;
            if at > 0 {
                let run = self.seen[..at].iter().rev().zip(self.seen.iter().rev()).take(32).take_while(|(a, b)| a == b);
                self.length = run.count();
                self.pointer = at;
            }
        }
        self.matches[key] = n as u32;
    }
}

pub fn pack(data: &[u8]) -> Vec<u8> {
    let mut model = Model::new(data.len());
    let mut w = Writer::new();
    for &byte in data {
        for i in (0..8).rev() {
            let bit = byte as u32 >> i & 1;
            w.put(bit, model.p);
            model.learn(bit);
        }
    }
    w.finish()
}

/// Undo `pack`. `len` is the length of the original. If only the start of the
/// packed data is there, returns what can be told from it.
pub fn unpack(packed: &[u8], len: usize, whole: bool) -> Vec<u8> {
    let mut model = Model::new(len);
    let mut r = Reader::new(packed);
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        let mut byte = 0u32;
        for _ in 0..8 {
            let bit = r.get(model.p);
            model.learn(bit);
            byte = byte << 1 | bit;
        }
        if !whole && r.dry {
            break;
        }
        out.push(byte as u8);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    #[test]
    fn everything_comes_back() {
        let mut rng = Rng::new(1);
        let noise: Vec<u8> = (0..3000).map(|_| rng.next_u32() as u8).collect();
        let source = include_bytes!("pack.rs");
        let zeros = [0u8; 5000];
        let cases: [&[u8]; 7] = [b"", b"a", b"Vidimo se u 5!", &noise, source, &zeros, "čćžšđ 🎉".as_bytes()];
        for data in cases {
            let packed = pack(data);
            assert_eq!(unpack(&packed, data.len(), true), data);
        }
        assert!(pack(source).len() * 7 < source.len() * 2, "{} of {}", pack(source).len(), source.len());
        assert!(pack(&zeros).len() < 20);
        assert!(pack(&noise).len() < 3100);
    }

    #[test]
    fn the_start_is_readable_on_its_own() {
        let data = include_bytes!("pack.rs");
        let packed = pack(data);
        let start = unpack(&packed[..700], data.len(), false);
        assert!(start.len() > 1000 && data.starts_with(&start), "{}", start.len());
    }
}
