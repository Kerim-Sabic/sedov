//! Pictures that sharpen as they arrive.
//!
//! A photo is split into scales, from a tiny blurry version up to the finest
//! detail (a wavelet transform), and sent most important bits first. So any
//! beginning of the data is a complete picture, just a softer one: the other
//! phone shows it after a fraction of a second and refines it from there, and
//! the sender can choose its size to the byte.
//!
//! Each bit is predicted from what is already known around it, at the coarser
//! scale and in the other colours, with the machinery of [`crate::pack`].

use crate::pack::{stretch_table, Mixer, Reader, Writer};

/// Bytes before the actual data: width, height, first bit plane.
pub const HEADER: usize = 5;
/// Blocks without anything in them cost one decision instead of 64.
const BLOCK: usize = 8;
/// Empty rows and columns around each band, so neighbours always exist.
const EDGE: usize = 2;
pub const MAX_SIDE: usize = 4096;

pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

// ---- wavelet transform ----

/// Lifting steps of the CDF 9/7 wavelet, and the gain that keeps energy the same.
const LIFT: [(usize, f32); 4] = [(1, -1.586_134_3), (0, -0.052_980_12), (1, 0.882_911_1), (0, 0.443_506_85)];
const GAIN: f32 = 1.149_604_4;

/// One plane of numbers, transformed in place.
struct Plane {
    w: usize,
    h: usize,
    v: Vec<f32>,
}

fn mirror(i: isize, n: usize) -> usize {
    let last = n as isize - 1;
    (if i < 0 {
        -i
    } else if i > last {
        2 * last - i
    } else {
        i
    }) as usize
}

fn lift_row(row: &mut [f32], (parity, k): (usize, f32)) {
    let n = row.len();
    for i in (parity..n).step_by(2) {
        row[i] += k * (row[mirror(i as isize - 1, n)] + row[mirror(i as isize + 1, n)]);
    }
}

impl Plane {
    /// The same lifting step, on whole rows at once.
    fn lift_columns(&mut self, w: usize, h: usize, (parity, k): (usize, f32), sum: &mut [f32]) {
        for y in (parity..h).step_by(2) {
            let (a, b) = (mirror(y as isize - 1, h) * self.w, mirror(y as isize + 1, h) * self.w);
            for ((s, a), b) in sum.iter_mut().zip(&self.v[a..a + w]).zip(&self.v[b..b + w]) {
                *s = a + b;
            }
            self.v[y * self.w..][..w].iter_mut().zip(&*sum).for_each(|(v, s)| *v += k * s);
        }
    }

    fn forward(&mut self, levels: usize) {
        let mut spare = vec![0.0f32; self.w * self.h];
        let mut line = vec![0.0f32; self.w];
        let (mut w, mut h) = (self.w, self.h);
        for _ in 0..levels {
            for row in self.v.chunks_mut(self.w).take(h) {
                LIFT.iter().for_each(|&l| lift_row(&mut row[..w], l));
                line[..w].copy_from_slice(&row[..w]);
                let (low, high) = row[..w].split_at_mut(w.div_ceil(2));
                low.iter_mut().zip(line[..w].iter().step_by(2)).for_each(|(o, i)| *o = i * GAIN);
                high.iter_mut().zip(line[1..w].iter().step_by(2)).for_each(|(o, i)| *o = i / GAIN);
            }
            LIFT.iter().for_each(|&l| self.lift_columns(w, h, l, &mut line[..w]));
            for y in 0..h {
                let (to, gain) = if y % 2 == 0 { (y / 2, GAIN) } else { (h.div_ceil(2) + y / 2, 1.0 / GAIN) };
                let from = &self.v[y * self.w..][..w];
                spare[to * self.w..][..w].iter_mut().zip(from).for_each(|(o, i)| *o = i * gain);
            }
            for y in 0..h {
                self.v[y * self.w..][..w].copy_from_slice(&spare[y * self.w..][..w]);
            }
            (w, h) = (w.div_ceil(2), h.div_ceil(2));
        }
    }

    fn inverse(&mut self, levels: usize) {
        let mut spare = vec![0.0f32; self.w * self.h];
        let mut line = vec![0.0f32; self.w];
        for level in (0..levels).rev() {
            let (w, h) = (size(self.w, level), size(self.h, level));
            for y in 0..h {
                let (at, gain) = if y % 2 == 0 { (y / 2, 1.0 / GAIN) } else { (h.div_ceil(2) + y / 2, GAIN) };
                let from = &self.v[at * self.w..][..w];
                spare[y * self.w..][..w].iter_mut().zip(from).for_each(|(o, i)| *o = i * gain);
            }
            for y in 0..h {
                self.v[y * self.w..][..w].copy_from_slice(&spare[y * self.w..][..w]);
            }
            LIFT.iter().rev().for_each(|&(p, k)| self.lift_columns(w, h, (p, -k), &mut line[..w]));
            for row in self.v.chunks_mut(self.w).take(h) {
                let (low, high) = row[..w].split_at(w.div_ceil(2));
                line[..w].iter_mut().step_by(2).zip(low).for_each(|(o, i)| *o = i / GAIN);
                line[1..w].iter_mut().step_by(2).zip(high).for_each(|(o, i)| *o = i * GAIN);
                LIFT.iter().rev().for_each(|&(p, k)| lift_row(&mut line[..w], (p, -k)));
                row[..w].copy_from_slice(&line[..w]);
            }
        }
    }
}

/// Side length after halving `level` times.
fn size(n: usize, level: usize) -> usize {
    (0..level).fold(n, |n, _| n.div_ceil(2))
}

/// Scales in a picture: down to about 8 pixels.
fn levels(w: usize, h: usize) -> usize {
    ((w.min(h) / 8).max(1).ilog2() as usize).min(7)
}

// ---- one band of coefficients ----

struct Band {
    /// Where it lives in its plane.
    colour: usize,
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    stride: usize,
    /// 0 is the finest scale.
    level: usize,
    /// 0: the coarsest picture itself, then horizontal, vertical, diagonal detail.
    kind: usize,
    /// How much a unit of error in here matters to the eye.
    weight: f32,
    /// Magnitudes as far as known, padded by `EDGE`, and which are negative.
    known: Vec<u16>,
    minus: Vec<bool>,
    /// The real ones, when encoding.
    truth: Vec<u16>,
    /// Blocks with anything in them so far, padded by one block.
    live: Vec<bool>,
    blocks: (usize, usize),
    /// The lowest bit plane each block is known down to.
    plane: Vec<u8>,
    /// Same place, one scale coarser; and the same place in brightness.
    parent: Option<usize>,
    bright: Option<usize>,
}

impl Band {
    fn at(&self, x: usize, y: usize) -> usize {
        (y + EDGE) * self.stride + x + EDGE
    }
}

/// All bands in the order they are sent: coarse to fine, brightness first.
fn bands(w: usize, h: usize) -> Vec<Band> {
    let levels = levels(w, h);
    let mut out: Vec<Band> = Vec::new();
    for step in 0..=levels {
        // Step 0 is the coarsest picture, step s the details of level `levels - s`.
        let level = if step == 0 { levels.saturating_sub(1) } else { levels - step };
        for kind in if step == 0 { 0..1 } else { 1..4 } {
            for colour in 0..3 {
                let (lw, lh) = if step == 0 {
                    (size(w, levels), size(h, levels))
                } else {
                    (size(w, level + 1), size(h, level + 1))
                };
                let (fw, fh) = if step == 0 { (lw, lh) } else { (size(w, level), size(h, level)) };
                let (x, bw) = if kind & 1 == 1 { (lw, fw - lw) } else { (0, lw) };
                let (y, bh) = if kind & 2 == 2 { (lh, fh - lh) } else { (0, lh) };
                let blocks = (bw.div_ceil(BLOCK), bh.div_ceil(BLOCK));
                let find = |s: usize, c: usize| {
                    out.iter().position(|b| b.colour == c && b.kind == kind && s > 0 && b.level == s)
                };
                let parent = if step >= 2 { find(level + 1, colour) } else { None };
                let bright = if colour > 0 { out.iter().rposition(|b| b.colour == 0) } else { None };
                out.push(Band {
                    colour,
                    x,
                    y,
                    w: bw,
                    h: bh,
                    stride: bw + 2 * EDGE,
                    level,
                    kind,
                    weight: weight(colour, kind, level),
                    known: vec![0; (bw + 2 * EDGE) * (bh + 2 * EDGE)],
                    minus: vec![false; (bw + 2 * EDGE) * (bh + 2 * EDGE)],
                    truth: Vec::new(),
                    live: vec![false; (blocks.0 + 2) * (blocks.1 + 2)],
                    blocks,
                    plane: vec![16; blocks.0 * blocks.1],
                    parent,
                    bright,
                });
            }
        }
    }
    out
}

/// The eye is less strict about the finest detail, and about colour.
fn weight(colour: usize, kind: usize, level: usize) -> f32 {
    if kind == 0 {
        return if colour == 0 { 1.0 } else { 0.8 };
    }
    let fine: [f32; 3] = if colour == 0 { [0.55, 0.85, 1.0] } else { [0.18, 0.34, 0.5] };
    let base = fine.get(level).copied().unwrap_or(if colour == 0 { 1.0 } else { 0.7 });
    if kind == 3 {
        base * [0.7, 0.8, 0.9].get(level).copied().unwrap_or(1.0)
    } else {
        base
    }
}

// ---- modelling ----

/// Writes bits, or reads them back.
trait Coder {
    fn code(&mut self, bit: u32, p: u32) -> u32;
    fn done(&self) -> bool;
}

struct Encoding {
    w: Writer,
    budget: usize,
}

impl Coder for Encoding {
    fn code(&mut self, bit: u32, p: u32) -> u32 {
        self.w.put(bit, p);
        bit
    }
    fn done(&self) -> bool {
        self.w.out.len() + 1 >= self.budget
    }
}

impl Coder for Reader<'_> {
    fn code(&mut self, _: u32, p: u32) -> u32 {
        self.get(p)
    }
    fn done(&self) -> bool {
        self.dry
    }
}

/// Predicts one kind of decision from three descriptions of its surroundings.
struct Guess {
    /// Probability (22 bits) and count (10 bits) per context.
    tables: [Vec<u32>; 3],
    mixer: Mixer,
}

impl Guess {
    fn new(contexts: [usize; 3], rows: usize) -> Self {
        Guess { tables: contexts.map(|n| vec![1 << 31; n]), mixer: Mixer::new(4, rows, 5, 26_000) }
    }

    fn code(&mut self, coder: &mut impl Coder, stretch: &[i16], bit: u32, contexts: [usize; 3], row: usize) -> u32 {
        for (t, &c) in self.tables.iter().zip(&contexts) {
            self.mixer.add(stretch[(t[c] >> 20) as usize] as i32);
        }
        self.mixer.add(256);
        let p = self.mixer.mix(row);
        let bit = coder.code(bit, (p as u32 * 16 + 8).clamp(48, 65536 - 48));
        self.mixer.learn(bit);
        for (t, &c) in self.tables.iter_mut().zip(&contexts) {
            let (p, count) = (t[c] >> 10, t[c] & 1023);
            let goal = if bit == 1 { (1 << 22) - 1 } else { 0 };
            let p = p as i32 + (goal - p as i32) / (count as i32 + 2);
            t[c] = (p as u32) << 10 | (count + 1).min(250);
        }
        bit
    }
}

/// Logarithmic scale for sums of magnitudes: 0, 1, 2, 3-4, 5-6, 7-9, ...
fn grade(v: u32) -> usize {
    match v {
        0..=2 => v as usize,
        3..=4 => 3,
        5..=6 => 4,
        7..=9 => 5,
        10..=14 => 6,
        15..=22 => 7,
        23..=36 => 8,
        37..=60 => 9,
        61..=100 => 10,
        _ => 11,
    }
}

struct Picturing {
    stretch: Vec<i16>,
    block: Guess,
    first: Guess,
    more: Guess,
    sign: Guess,
}

impl Picturing {
    fn new() -> Self {
        Picturing {
            stretch: stretch_table(),
            block: Guess::new([10 * 8 * 4, 12 * 8 * 2, 10 * 12], 24),
            first: Guess::new([12 * 12 * 12 * 4, 12 * 8 * 12, 12 * 12 * 12 * 2], 48),
            more: Guess::new([12 * 3 * 2, 12 * 8, 12 * 3], 6),
            sign: Guess::new([5 * 4, 25 * 3 * 4, 3 * 4], 4),
        }
    }

    /// Run through all bits of the picture until the coder has had enough.
    fn run(&mut self, bands: &mut [Band], top: u32, coder: &mut impl Coder) {
        for plane in (0..top).rev() {
            for b in 0..bands.len() {
                let (before, rest) = bands.split_at_mut(b);
                if !self.band(&mut rest[0], before, plane, coder) {
                    return;
                }
            }
        }
    }

    /// One bit plane of one band. Returns false when the coder is done.
    fn band(&mut self, b: &mut Band, others: &[Band], plane: u32, coder: &mut impl Coder) -> bool {
        let parent = b.parent.map(|i| &others[i]);
        let bright = b.bright.map(|i| &others[i]);
        let colour = (b.colour > 0) as usize;
        let place = (b.level.min(2) + if b.kind == 0 { 1 } else { 0 }).min(3) + 4 * colour;
        let (across, down) = b.blocks;
        for by in 0..down {
            for bx in 0..across {
                if coder.done() {
                    return false;
                }
                let block = (by + 1) * (across + 2) + bx + 1;
                let (x0, y0) = (bx * BLOCK, by * BLOCK);
                let (x1, y1) = ((x0 + BLOCK).min(b.w), (y0 + BLOCK).min(b.h));
                let empty = !b.live[block];
                if empty {
                    let s = across + 2;
                    let near = [block - 1, block + 1, block - s, block + s].iter().filter(|&&i| b.live[i]).count() * 2
                        + [block - s - 1, block - s + 1, block + s - 1, block + s + 1].iter().any(|&i| b.live[i])
                            as usize;
                    // The largest value in the same place, one scale up.
                    let up = parent.map_or(0, |p| {
                        let (px, py) = ((x0 / 2).min(p.w.saturating_sub(1)), (y0 / 2).min(p.h.saturating_sub(1)));
                        let mut most = 0;
                        for y in py..(py + BLOCK / 2).min(p.h) {
                            let row = p.at(px, y);
                            most = p.known[row..row + (BLOCK / 2).min(p.w - px)].iter().fold(most, |m, &v| m.max(v));
                        }
                        grade((most as u32 >> plane).min(100))
                    });
                    let light = bright.map_or(0, |l| {
                        let i = (by.min(l.blocks.1 - 1) + 1) * (l.blocks.0 + 2) + bx.min(l.blocks.0 - 1) + 1;
                        1 + l.live[i] as usize
                    });
                    let truth = !b.truth.is_empty()
                        && (y0..y1).any(|y| b.truth[b.at(x0, y)..b.at(x1, y)].iter().any(|t| t >> plane > 0));
                    let contexts =
                        [near * 32 + place * 4 + light, up * 16 + place * 2 + (near > 0) as usize, near * 12 + up];
                    if self.block.code(coder, &self.stretch, truth as u32, contexts, place + 8 * light) == 0 {
                        b.plane[by * across + bx] = plane as u8;
                        continue;
                    }
                    b.live[block] = true;
                }
                let mut found = !empty;
                for y in y0..y1 {
                    for x in x0..x1 {
                        let i = b.at(x, y);
                        // If nothing was found so far, it must be the last one.
                        let sure = !found && x == x1 - 1 && y == y1 - 1;
                        found |= self.number(b, parent, bright, (x, y), i, plane, place, sure, coder);
                    }
                }
                b.plane[by * across + bx] = plane as u8;
            }
        }
        true
    }

    /// One bit of one coefficient. Returns whether it is anything but zero.
    #[allow(clippy::too_many_arguments)]
    #[inline]
    fn number(
        &mut self,
        b: &mut Band,
        parent: Option<&Band>,
        bright: Option<&Band>,
        (x, y): (usize, usize),
        i: usize,
        plane: u32,
        place: usize,
        sure: bool,
        coder: &mut impl Coder,
    ) -> bool {
        let s = b.stride;
        let k = &b.known;
        let m = |i: usize| (k[i] as u32 >> plane).min(63);
        let truth = if b.truth.is_empty() { 0 } else { b.truth[i] as u32 >> plane & 1 };
        let (left, right, above, below) = (m(i - 1), m(i + 1), m(i - s), m(i + s));
        let corners = m(i - s - 1) + m(i - s + 1) + m(i + s - 1) + m(i + s + 1);
        // Detail runs along edges: above and below for horizontal detail.
        let (along, beside) = match b.kind {
            1 => (above + below, left + right),
            2 => (left + right, above + below),
            _ => ((above + below).max(left + right), (above + below).min(left + right)),
        };
        let look = |o: &Band, x: usize, y: usize| o.known[o.at(x.min(o.w - 1), y.min(o.h - 1))] as u32 >> plane;
        let up = parent.filter(|p| p.w > 0 && p.h > 0).map_or(0, |p| look(p, x / 2, y / 2).min(63));

        if k[i] > 0 {
            let sum = grade(2 * (along + beside) + corners);
            let size = ((k[i] as u32 >> plane) / 2).min(3) as usize - 1;
            let contexts = [sum * 6 + size * 2 + (up > 1) as usize, grade(up) * 8 + place, sum * 3 + size];
            let bit = self.more.code(coder, &self.stretch, truth, contexts, size * 2 + (place > 3) as usize);
            b.known[i] |= (bit << plane) as u16;
            return true;
        }
        let far = m(i - 2) + m(i - 2 * s);
        let light = bright.filter(|l| l.w > 0 && l.h > 0).map_or(0, |l| look(l, x, y).min(63));
        let all = grade(3 * along + 2 * beside + corners + 2 * up + far + light);
        let contexts = [
            ((grade(along) * 12 + grade(beside)) * 12 + grade(corners)) * 4 + b.kind,
            (all * 8 + place) * 12 + grade(far + corners),
            ((grade(up) * 12 + grade(2 * light + (left + above) / 4)) * 12 + grade(left + above + far)) * 2
                + (place > 3) as usize,
        ];
        let bit =
            if sure { 1 } else { self.first.code(coder, &self.stretch, truth, contexts, all * 4 + b.level.min(3)) };
        if bit == 0 {
            return false;
        }
        let sign = |i: usize| {
            if b.known[i] == 0 {
                0i32
            } else if b.minus[i] {
                -1
            } else {
                1
            }
        };
        let (h, v) = (sign(i - 1) + sign(i + 1), sign(i - s) + sign(i + s));
        let d = (sign(i - s - 1) + sign(i + s + 1) + 2) as usize;
        let (h, v) = ((h + 2) as usize, (v + 2) as usize);
        let same = bright.filter(|l| l.w > 0 && l.h > 0).map_or(0, |l| {
            let j = l.at(x.min(l.w - 1), y.min(l.h - 1));
            if l.known[j] == 0 {
                0
            } else {
                1 + l.minus[j] as usize
            }
        });
        let contexts = [h * 4 + b.kind, ((h * 5 + v) * 3 + same) * 4 + b.kind, same * 4 + b.kind];
        let row = (d > 2) as usize + 2 * (b.colour > 0) as usize;
        let minus = self.sign.code(coder, &self.stretch, b.truth_sign(i) as u32, contexts, row);
        b.minus[i] = minus == 1;
        b.known[i] = 1 << plane;
        true
    }
}

impl Band {
    /// While encoding, signs are known from the start; `minus` keeps them.
    fn truth_sign(&self, i: usize) -> bool {
        self.minus[i]
    }
}

// ---- whole pictures ----

/// `rgba` holds `width * height` pixels; transparency is ignored. The result
/// is at most `budget` bytes long.
pub fn encode(rgba: &[u8], width: usize, height: usize, budget: usize) -> Vec<u8> {
    assert!(width > 0 && height > 0 && width <= MAX_SIDE && height <= MAX_SIDE && rgba.len() == 4 * width * height);
    let mut planes: Vec<Plane> =
        (0..3).map(|_| Plane { w: width, h: height, v: Vec::with_capacity(width * height) }).collect();
    for p in rgba.chunks_exact(4) {
        let (r, g, b) = (p[0] as f32, p[1] as f32, p[2] as f32);
        let y = 0.299 * r + 0.587 * g + 0.114 * b;
        planes[0].v.push(y - 128.0);
        planes[1].v.push((b - y) * 0.564);
        planes[2].v.push((r - y) * 0.713);
    }
    planes.iter_mut().for_each(|p| p.forward(levels(width, height)));

    let mut bands = bands(width, height);
    let mut most = 0;
    for b in &mut bands {
        b.truth = vec![0; b.known.len()];
        for y in 0..b.h {
            let row = &planes[b.colour].v[(b.y + y) * width + b.x..][..b.w];
            for (x, v) in row.iter().enumerate() {
                let i = (y + EDGE) * b.stride + x + EDGE;
                b.truth[i] = (v.abs() * b.weight).min(32767.0) as u16;
                b.minus[i] = *v < 0.0;
                most = most.max(b.truth[i]);
            }
        }
    }
    let top = 16 - most.leading_zeros();
    let mut out = Vec::with_capacity(budget);
    out.extend((width as u16).to_be_bytes());
    out.extend((height as u16).to_be_bytes());
    out.push(top as u8);
    let mut coder = Encoding { w: Writer::new(), budget: budget.max(HEADER + 1) - HEADER };
    Picturing::new().run(&mut bands, top, &mut coder);
    out.extend(coder.w.finish());
    // It only looks at the budget once per block.
    out.truncate(budget.max(HEADER));
    out
}

/// Size of an encoded picture, from its first few bytes.
pub fn dimensions(data: &[u8]) -> Option<(usize, usize)> {
    let side = |i: usize| Some(u16::from_be_bytes([*data.get(i)?, *data.get(i + 1)?]) as usize);
    let (w, h) = (side(0)?, side(2)?);
    (w > 0 && h > 0 && w <= MAX_SIDE && h <= MAX_SIDE).then_some((w, h))
}

/// The picture as far as `data` tells. Any beginning will do.
pub fn decode(data: &[u8]) -> Option<Picture> {
    let (width, height) = dimensions(data)?;
    let top = *data.get(4)? as u32;
    if top > 15 {
        return None;
    }
    let mut bands = bands(width, height);
    if data.len() > HEADER {
        Picturing::new().run(&mut bands, top, &mut Reader::new(&data[HEADER..]));
    }
    let mut planes: Vec<Plane> = (0..3).map(|_| Plane { w: width, h: height, v: vec![0.0; width * height] }).collect();
    for b in &bands {
        let out = &mut planes[b.colour].v;
        for y in 0..b.h {
            let row = &mut out[(b.y + y) * width + b.x..][..b.w];
            for (x, v) in row.iter_mut().enumerate() {
                let i = b.at(x, y);
                if b.known[i] > 0 {
                    // Within what is still open, smaller is likelier.
                    let open = (1u32 << b.plane[y / BLOCK * b.blocks.0 + x / BLOCK].min(15)) as f32;
                    let size = (b.known[i] as f32 + 0.42 * open) / b.weight;
                    *v = if b.minus[i] { -size } else { size };
                }
            }
        }
    }
    planes.iter_mut().for_each(|p| p.inverse(levels(width, height)));
    let mut rgba = Vec::with_capacity(4 * width * height);
    for ((y, u), v) in planes[0].v.iter().zip(&planes[1].v).zip(&planes[2].v) {
        let y = y + 128.0;
        let (b, r) = (y + u / 0.564, y + v / 0.713);
        let g = (y - 0.299 * r - 0.114 * b) / 0.587;
        rgba.extend([r, g, b].map(|c| (c + 0.5).clamp(0.0, 255.0) as u8));
        rgba.push(255);
    }
    Some(Picture { width, height, rgba })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    /// Something like a photo: smooth areas, edges, texture, colour.
    fn scene(w: usize, h: usize) -> Vec<u8> {
        let mut rng = Rng::new(3);
        (0..w * h)
            .flat_map(|i| {
                let (x, y) = ((i % w) as f32, (i / w) as f32);
                let hill = 0.6 * h as f32 + 20.0 * (x * 0.05).sin();
                let grain = (rng.unit() as f32 - 0.5) * if y > hill { 40.0 } else { 3.0 };
                let sun = ((x - 40.0).powi(2) + (y - 30.0).powi(2)).sqrt() < 15.0;
                let c = if sun {
                    [250.0, 220.0, 90.0]
                } else if y > hill {
                    [60.0, 110.0, 40.0]
                } else {
                    [90.0 + y, 150.0, 230.0 - y]
                };
                let c = c.map(|c| (c + grain).clamp(0.0, 255.0) as u8);
                [c[0], c[1], c[2], 255]
            })
            .collect()
    }

    fn psnr(a: &[u8], b: &[u8]) -> f64 {
        let e: f64 =
            a.iter().zip(b).map(|(a, b)| (*a as f64 - *b as f64).powi(2)).sum::<f64>() / (a.len() * 3 / 4) as f64;
        10.0 * (255.0f64.powi(2) / e).log10()
    }

    #[test]
    fn the_transform_is_reversible_and_keeps_energy() {
        let mut rng = Rng::new(8);
        for (w, h) in [(64, 64), (37, 90), (9, 8), (201, 17)] {
            let v: Vec<f32> = (0..w * h).map(|_| rng.gauss() as f32).collect();
            let mut p = Plane { w, h, v: v.clone() };
            p.forward(levels(w, h));
            let energy = |v: &[f32]| v.iter().map(|v| v * v).sum::<f32>();
            assert!((energy(&p.v) / energy(&v) - 1.0).abs() < 0.12, "{w}x{h}: {}", energy(&p.v) / energy(&v));
            p.inverse(levels(w, h));
            assert!(p.v.iter().zip(&v).all(|(a, b)| (a - b).abs() < 1e-3));
        }
    }

    #[test]
    fn every_beginning_is_a_picture_and_more_is_better() {
        let (w, h) = (161, 120);
        let photo = scene(w, h);
        let data = encode(&photo, w, h, 6000);
        assert!(data.len() <= 6000 && data.len() > 5900, "{}", data.len());
        let mut last = 0.0;
        for n in [HEADER, 40, 150, 500, 1500, 4000, data.len()] {
            let p = decode(&data[..n]).unwrap();
            assert_eq!((p.width, p.height, p.rgba.len()), (w, h, 4 * w * h));
            let q = psnr(&photo, &p.rgba);
            println!("{n} bytes: {q:.1} dB");
            assert!(q > last - 0.05, "{n} bytes: {q:.1} after {last:.1}");
            last = q;
        }
        assert!(last > 27.0);
    }

    #[test]
    fn odd_sizes_and_nonsense_are_handled() {
        for (w, h) in [(1, 1), (1, 50), (3, 2), (16, 9), (100, 7)] {
            let photo = scene(w, h);
            let data = encode(&photo, w, h, 4000);
            let q = psnr(&photo, &decode(&data).unwrap().rgba);
            assert!(q > 30.0, "{w}x{h}: {q:.1} dB");
        }
        let mut rng = Rng::new(1);
        for _ in 0..60 {
            let mut junk: Vec<u8> = (0..200).map(|_| rng.next_u32() as u8).collect();
            (junk[0], junk[2], junk[4]) = (0, 0, junk[4] % 17);
            decode(&junk);
        }
        assert!(decode(&[]).is_none());
    }
}
