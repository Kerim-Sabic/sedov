//! Sound to packets.
//!
//! Everything the receiver needs to know about the room it learns from the
//! frame itself. The beacon gives timing and a first picture of the echoes.
//! The header, once decoded, is as good as a second beacon. After that every
//! symbol, as far as it can be guessed, keeps the picture current while
//! phones and people move. And once error correction has turned a group of
//! symbols from guesses into facts, the receiver goes over them again.
//!
//! Busy phones lose bits of sound, or pause for a moment, and everything after
//! that comes too early or too late. The pilots tell, and tell where to go on.

use super::detect::{Detector, Hit, WINDOW};
use super::header::{self, Header, Kind};
use super::room::{trust, Ffts, Heard, OnAir, Room, LEAD};
use super::track::Track;
use super::tx::{analyse, fill_symbol, packet_crc, pilot, ramp, synthesize, Beacon, Packer};
use super::{
    bits_to_bytes, interleaver, is_pilot, pilot_quadrants, qam, scramble, Channel, Coding, ToneMap, BANDS,
    BAND_CARRIERS, CARRIERS, FIRST_CARRIER, GUARD, N, PACKET, SYMBOL,
};
use crate::complex::C32;
use crate::conv::Viterbi;
use crate::dsp::Sinc;
use crate::ldpc::INFO_BITS;
use std::collections::VecDeque;
use std::f32::consts::TAU;

const LDPC_ITERATIONS: usize = 40;
/// No frame is longer; whatever claims to be is not worth waiting for.
const MAX_SYMBOLS: usize = 160;
/// Times each symbol is guessed; every guess starts from a cleaner signal.
const ROUNDS: usize = 2;
/// Solver steps per symbol to keep the room model current.
const LEARN_PASSES: usize = 5;
/// Log-likelihood ratio of a bit that is known for certain.
const CERTAIN: f32 = 40.0;
/// Error, relative to the signal, that no model explains: carriers disturbing
/// each other because the phones move within a symbol.
const SELF_NOISE: f32 = 6e-4;
/// When the pilots match this much worse than usual, the sound may have jumped.
const ASTRAY: f32 = 0.5;
/// How much they must stand out in another place, in units of what chance
/// brings about on average. In a whole search it hardly ever gets to 5.
const FOUND: f32 = 6.0;
/// An error that grows this much from one symbol to the next is an accident.
const SUDDEN: f32 = 4.0;

/// What a frame revealed about the path between the phones.
#[derive(Clone, Debug)]
pub struct Report {
    /// Power gain of each carrier.
    pub gain: Vec<f32>,
    /// Background noise on each carrier, for a signal of unit power.
    pub noise: Vec<f32>,
    /// Error in each sub-band that grows with the signal: echo, distortion
    /// and motion, relative to the signal.
    pub error: [f32; BANDS],
    /// Average signal quality over the sub-bands in use.
    pub snr_db: f32,
    /// Difference between the two devices' clocks, plus Doppler.
    pub drift_ppm: f32,
    pub packets_ok: u32,
    pub packets_lost: u32,
    /// Packets lost to gaps in the sound, which say nothing about the path.
    pub packets_cut: u32,
}

#[derive(Clone, Debug)]
pub enum Event {
    /// A frame announced itself.
    Beacon {
        channel: Channel,
        score: f32,
    },
    Header {
        channel: Channel,
        header: Header,
    },
    /// One more symbol was demodulated; see [`Receiver::view`].
    Symbol,
    Packet {
        session: u32,
        index: u32,
        data: Box<[u8; PACKET]>,
    },
    /// The frame is over. `end` is the 48 kHz sample index just after it.
    Done {
        channel: Channel,
        header: Header,
        report: Box<Report>,
        end: u64,
    },
    /// It sounded like a frame, but the header did not decode.
    Lost {
        channel: Channel,
    },
}

/// The latest demodulated symbol, for display.
pub struct View {
    pub points: Vec<C32>,
    pub map: ToneMap,
    pub symbol: usize,
    pub snr_db: [f32; BANDS],
    /// The room's impulse response, first arrival at sample 40.
    pub echo: Vec<f32>,
}

/// What the receiver believes about the path between the phones.
#[derive(Clone)]
struct Link {
    room: Room,
    /// Waveform of the previous symbol, as far as it is known.
    previous: Vec<f32>,
    /// Background noise power per carrier.
    floor: Vec<f32>,
    /// Error relative to the signal, all sub-bands together.
    error: f32,
    /// How far each sub-band is from that average, noise included.
    uneven: [f32; BANDS],
    /// Symbols in a row that something went wrong with.
    accidents: u8,
}

/// Where a symbol keeps its bits and pilots.
struct Layout {
    map: ToneMap,
    amp: f32,
    active: Vec<usize>,
    quads: [u8; CARRIERS],
    symbol: usize,
}

/// What became of one window.
struct Equalised {
    points: Vec<C32>,
    /// One over each point's noise power.
    precision: Vec<f32>,
    /// Something went wrong here that says nothing about the room.
    broken: bool,
}

/// A data symbol whose packets are not complete yet.
struct Pending {
    symbol: usize,
    seen: Vec<C32>,
    /// The link just before it.
    link: Link,
    broken: bool,
}

enum Stage {
    Sounding,
    Header,
    Data,
}

struct Frame {
    hit: Hit,
    /// Input position at which the detector reported the beacon.
    noticed: u64,
    stage: Stage,
    /// Next symbol to demodulate, counted from the header.
    symbol: usize,
    track: Track,
    /// How well the pilots usually match what they should be, from 0 to 1.
    fit: f32,
    /// They do not, so wait for enough sound to look for them elsewhere.
    seeking: bool,
    /// Samples by which the next symbol is somewhere else.
    jump: f64,
    link: Option<Link>,
    /// What the carriers held just before the beacon.
    quiet: Vec<C32>,
    /// Where the beacon and header symbols were, for a second look once the
    /// header's content is known. None if the sound was cut there.
    centres: Vec<Option<f64>>,
    header: Option<Header>,
    pending: VecDeque<Pending>,
    /// Soft bits of the header, or of all pending symbols.
    soft: Vec<f32>,
    /// What error correction made of the same bits; zero where it has no say yet.
    sure: Vec<f32>,
    /// Where the current group of packets starts in them.
    at: usize,
    groups: VecDeque<usize>,
    next_index: u32,
    ok: u32,
    lost: u32,
    cut: u32,
    /// Sum of the signal quality over symbols, and how many there were.
    snr: (f32, f32),
    /// Sum over symbols of each sub-band's error, and how many there were.
    errors: ([f32; BANDS], f32),
}

pub struct Receiver {
    ffts: Ffts,
    sinc: Sinc,
    packer: Packer,
    viterbi: Viterbi,
    demapper: qam::Demapper,
    detector: Detector,
    beacons: [Beacon; 2],
    /// Recent input; `buf[0]` is sample number `base`.
    buf: Vec<f32>,
    base: u64,
    scan_at: u64,
    /// Start of the latest frame, so its beacon is not mistaken for a new one.
    last_start: u64,
    frame: Option<Box<Frame>>,
    events: VecDeque<Event>,
    view: View,
    /// Most times a group of packets is demodulated again with the help of
    /// what error correction made of it.
    replays: usize,
}

impl Default for Receiver {
    fn default() -> Self {
        Self::new()
    }
}

impl Receiver {
    pub fn new() -> Self {
        let ffts = Ffts::new();
        let beacons = Channel::ALL.map(|c| Beacon::new(&ffts.one, c));
        Receiver {
            detector: Detector::new(&beacons),
            beacons,
            ffts,
            // Signal ends at 20 kHz and images start at 28, so a short kernel does.
            sinc: Sinc::new(24, 256, 1.0, 6.0),
            packer: Packer::new(),
            viterbi: Viterbi::new(),
            demapper: qam::Demapper::new(),
            buf: Vec::new(),
            base: 0,
            scan_at: 0,
            last_start: u64::MAX,
            frame: None,
            events: VecDeque::new(),
            view: View {
                points: vec![C32::ZERO; CARRIERS],
                map: ToneMap::EMPTY,
                symbol: 0,
                snr_db: [0.0; BANDS],
                echo: vec![0.0; N],
            },
            replays: 3,
        }
    }

    /// Feed microphone samples at 48 kHz, in chunks of any size.
    pub fn push(&mut self, samples: &[f32]) {
        self.buf.extend(samples.iter().map(|v| if v.is_finite() { *v } else { 0.0 }));
        while self.advance() {}
        // Keep enough history to go back to the start of a frame just noticed,
        // and to look at its beacon again.
        let keep = match &self.frame {
            Some(f) if matches!(f.stage, Stage::Sounding | Stage::Header) => self.scan_at.min(f.hit.start),
            Some(f) => self.scan_at.min(f.track.centre as u64),
            None => self.scan_at,
        };
        let drop = keep.saturating_sub(self.base + 3 * N as u64) as usize;
        if drop > 4 * N {
            self.buf.drain(..drop);
            self.base += drop as u64;
        }
    }

    pub fn poll(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    pub fn view(&self) -> &View {
        &self.view
    }

    /// Samples received so far.
    pub fn position(&self) -> u64 {
        self.base + self.buf.len() as u64
    }

    /// Forget what was heard so far, such as our own voice.
    pub fn reset(&mut self) {
        self.base = self.position();
        self.buf.clear();
        self.scan_at = self.base;
        self.last_start = u64::MAX;
        self.frame = None;
        self.events.clear();
    }

    /// How often to go over a group of packets again if some of it did not
    /// decode. Zero is quickest, 3 gets the most out of a bad link.
    pub fn set_effort(&mut self, replays: usize) {
        self.replays = replays;
    }

    /// Whether a frame is being received right now.
    pub fn busy(&self) -> bool {
        self.frame.is_some()
    }

    /// Do the piece of work that needs the least further input. Going strictly
    /// by sample position makes the result independent of chunk sizes.
    fn advance(&mut self) -> bool {
        let end = self.position();
        let scan_needs = self.scan_at + WINDOW as u64;
        let frame_needs = self.frame.as_ref().map_or(u64::MAX, |f| match f.stage {
            // One more scan may find that a neighbouring peak was the real one.
            Stage::Sounding => (f.hit.start + (N + 2 * GUARD) as u64).max(f.noticed + N as u64 + 1),
            _ => {
                let more = if f.seeking { (f.outlook() - 1) * SYMBOL + N } else { 0 };
                f.track.centre as u64 + (N / 2 + 40 + more) as u64
            }
        });
        if end < scan_needs.min(frame_needs) {
            return false;
        }
        if frame_needs <= scan_needs {
            if let Some(mut f) = self.frame.take() {
                if self.step_frame(&mut f) {
                    self.frame = Some(f);
                }
            }
        } else {
            let at = (self.scan_at - self.base) as usize;
            let hit = self.detector.scan(self.scan_at, &self.buf[at..at + WINDOW]);
            self.scan_at += N as u64;
            if let Some(hit) = hit {
                self.consider(hit);
            }
        }
        true
    }

    fn consider(&mut self, hit: Hit) {
        if hit.start < self.base + (2 * GUARD) as u64 {
            return;
        }
        let same = hit.start.abs_diff(self.last_start) < N as u64;
        match &self.frame {
            // Two views of the same beacon: keep the stronger while there is time.
            Some(f) if same => {
                if !matches!(f.stage, Stage::Sounding) || hit.score <= f.hit.score {
                    return;
                }
            }
            None if same => return,
            // Data can resemble a beacon by chance, but not very well.
            Some(f) if matches!(f.stage, Stage::Data) && hit.score < 40.0 => return,
            _ => {}
        }
        self.last_start = hit.start;
        self.events.push_back(Event::Beacon { channel: hit.channel, score: hit.score });
        self.frame = Some(Box::new(Frame {
            hit,
            noticed: self.scan_at + (WINDOW - N) as u64,
            stage: Stage::Sounding,
            symbol: 0,
            track: Track::new(hit.start as f64, 1.0),
            fit: 0.0,
            seeking: false,
            jump: 0.0,
            link: None,
            quiet: Vec::new(),
            centres: Vec::new(),
            header: None,
            pending: VecDeque::new(),
            soft: Vec::new(),
            sure: Vec::new(),
            at: 0,
            groups: VecDeque::new(),
            next_index: 0,
            ok: 0,
            lost: 0,
            cut: 0,
            snr: (0.0, 0.0),
            errors: ([0.0; BANDS], 0.0),
        }));
    }

    /// Returns false when the frame is finished.
    fn step_frame(&mut self, f: &mut Frame) -> bool {
        match f.stage {
            Stage::Sounding => {
                self.sound(f);
                f.stage = Stage::Header;
                true
            }
            Stage::Header => self.read_header(f),
            Stage::Data => {
                let Some(h) = f.header else { return false };
                self.demodulate(f, &h.coding.map);
                self.decode_groups(f, &h);
                if f.groups.is_empty() {
                    self.finish(f);
                    return false;
                }
                true
            }
        }
    }

    /// Carrier amplitudes seen through the FFT window around `centre`.
    fn observe(&self, centre: f64, step: f64) -> Vec<C32> {
        let back = self.sinc.reach_back();
        let origin = centre - step * N as f64 / 2.0 - self.base as f64;
        let window: Vec<f32> = (0..N)
            .map(|i| {
                let p = origin + i as f64 * step;
                let k = p.floor();
                let at = k as isize - back as isize;
                if at >= 0 && at as usize + self.sinc.taps() <= self.buf.len() {
                    self.sinc.read(&self.buf[at as usize..], p - k)
                } else {
                    0.0
                }
            })
            .collect();
        analyse(&self.ffts.one, &window)
    }

    /// Learn timing, echoes and noise from the beacon.
    fn sound(&mut self, f: &mut Frame) {
        let beacon = &self.beacons[f.hit.channel as usize];
        let ramp = ramp(f.hit.channel);
        // The detector found the strongest path. Start early enough to catch
        // whatever arrives before it, then move to where that begins.
        let mut start = f.hit.start as f64 - (GUARD - LEAD) as f64;
        let half = N as f64 / 2.0;
        f.quiet = self.observe(start - (GUARD + 64) as f64 - half, 1.0);
        let step = self.stretch(beacon, start + half);
        let look = |start: f64| Room::sound(&self.ffts, beacon, &self.observe(start + half, step), &f.quiet, &ramp);
        let (room, _) = look(start);
        start += room.first_arrival() as f64 - LEAD as f64;
        let (room, floor) = look(start);
        self.view.echo.copy_from_slice(room.taps());
        f.track = Track::new(start, step);
        f.centres.push(Some(f.track.centre));
        f.track.next();
        let previous = beacon.wave.clone();
        f.link = Some(Link { room, previous, floor, error: 0.1, uneven: [1.0; BANDS], accidents: 0 });
    }

    /// How much slower the other phone's clock seems to run, or the hands move
    /// apart: received samples per transmitted one. Reading the beacon at the
    /// wrong pace blurs its carriers into the silent ones between them.
    fn stretch(&self, beacon: &Beacon, centre: f64) -> f64 {
        const PACE: f64 = 75e-6;
        let blur = |k: i32| -> f64 {
            let seen = self.observe(centre, 1.0 + k as f64 * PACE);
            let blocks = beacon.span().step_by(8).map(|c| {
                let level = seen[c..c + 8].iter().map(|v| v.norm_sqr()).sum::<f32>();
                (seen[c + 4].norm_sqr() / level.max(1e-20)) as f64
            });
            blocks.sum()
        };
        // It grows with the square of the error: fit a parabola to five points.
        let b: Vec<f64> = (-2..=2).map(blur).collect();
        let slope = (2.0 * (b[4] - b[0]) + b[3] - b[1]) / 10.0;
        let bend = (2.0 * (b[4] + b[0] - b[2]) - b[3] - b[1]) / 14.0;
        if bend <= 0.0 {
            return 1.0;
        }
        1.0 + (-slope / (2.0 * bend)).clamp(-2.5, 2.5) * PACE
    }

    /// Demodulate one symbol and append its soft bits to `f.soft`. Or, if it is
    /// not where it should be, ask to be called again with more sound.
    fn demodulate(&mut self, f: &mut Frame, map: &ToneMap) {
        let Some(mut link) = f.link.take() else { return };
        let channel = f.hit.channel;
        let layout = Layout::new(f.symbol, map);
        if f.symbol == 0 {
            f.fit = link.likely_fit(&layout);
        }
        let torn = f.seeking && self.seek(f, &link, map);
        let before = f.track;
        let (seen, fit) = self.align(&mut f.track, &link, channel, &layout);
        let astray = fit < ASTRAY * f.fit;
        if astray && !f.seeking {
            f.track = before;
            f.seeking = true;
            f.link = Some(link);
            return;
        }
        f.seeking = false;
        f.fit += if astray { -0.1 * f.fit } else { 0.3 * (fit - f.fit) };

        let old = link.clone();
        let Equalised { points, precision, broken } =
            self.equalise(&mut link, channel, &layout, &seen, None, &mut f.soft);
        f.sure.resize(f.soft.len(), 0.0);
        match f.stage {
            Stage::Data => f.pending.push_back(Pending { symbol: f.symbol, seen, link: old, broken }),
            _ => f.centres.push(Some(f.track.centre).filter(|_| !torn)),
        }

        let mut quality = [0.0f32; BANDS];
        layout.active.iter().for_each(|&c| quality[c / BAND_CARRIERS] += precision[c] / BAND_CARRIERS as f32);
        self.view = View {
            points,
            map: *map,
            symbol: f.symbol,
            snr_db: quality.map(|q| if q > 0.0 { 10.0 * q.max(1e-6).log10() } else { 0.0 }),
            echo: link.room.taps().to_vec(),
        };
        if !broken {
            let used = map.0.iter().filter(|&&b| b > 0).count().max(1) as f32;
            f.snr.0 += self.view.snr_db.iter().sum::<f32>() / used;
            f.snr.1 += 1.0;
            // It takes a few symbols to get to know the room.
            let weight = f.symbol.min(8) as f32;
            f.errors.0.iter_mut().zip(link.uneven).for_each(|(e, u)| *e += weight * u * link.error);
            f.errors.1 += weight;
        }

        f.link = Some(link);
        f.track.next();
        if f.jump != 0.0 {
            f.track.jump(std::mem::take(&mut f.jump));
        }
        f.symbol += 1;
        self.events.push_back(Event::Symbol);
    }

    /// Look for this symbol's pilots, and those of the next, far from where
    /// they were expected, and correct the track if they are there. Returns
    /// whether it was this very symbol that got cut.
    fn seek(&self, f: &mut Frame, link: &Link, map: &ToneMap) -> bool {
        // Agreement for each shift from -N to N, in units of the usual.
        let look = |ahead: usize| -> Vec<f32> {
            let layout = Layout::new(f.symbol + ahead, map);
            let mut x = vec![C32::ZERO; CARRIERS];
            for c in layout.pilots() {
                // All pilots count about the same, unless noise drowns them.
                let p = link.room.h[c] * layout.pilot(c);
                x[c] = p.scale(1.0 / (p.norm_sqr() + link.floor[c]).max(1e-20));
            }
            let mut wave = synthesize(&self.ffts.one, &x);
            wave.resize(2 * N, 0.0);
            let wanted = self.ffts.two.forward(&wave);
            let start = f.track.centre + ahead as f64 * f.track.step() * SYMBOL as f64 - N as f64 / 2.0;
            let start = start.round() as i64 - self.base as i64;
            let mut all = Vec::with_capacity(2 * N);
            for from in [start - N as i64, start] {
                let sound: Vec<f32> = (from..from + 2 * N as i64)
                    .map(|i| usize::try_from(i).ok().and_then(|i| self.buf.get(i)).copied().unwrap_or(0.0))
                    .collect();
                let both: Vec<C32> =
                    self.ffts.two.forward(&sound).iter().zip(&wanted).map(|(s, w)| *s * w.conj()).collect();
                all.extend_from_slice(&self.ffts.two.inverse(&both)[..N]);
            }
            let usual = (all.iter().map(|v| v * v).sum::<f32>() / all.len() as f32).sqrt().max(1e-20);
            all.iter().map(|v| v / usual).collect()
        };
        let first = look(0);
        let mut sum = first.clone();
        let count = f.outlook();
        for ahead in 1..count {
            sum.iter_mut().zip(look(ahead)).for_each(|(s, v)| *s += v);
        }
        let Some((place, best)) = sum.iter().copied().enumerate().max_by(|a, b| a.1.total_cmp(&b.1)) else {
            return false;
        };
        if best < FOUND * (count as f32).sqrt() || place.abs_diff(N) <= 4 {
            return false;
        }
        let shift = place as f64 - N as f64;
        let near = |at: usize| first[at.saturating_sub(4)..(at + 5).min(2 * N)].iter().fold(0.0f32, |a, b| a.max(*b));
        let (here, there) = (near(N), near(place));
        if here > there {
            // Most of this symbol came before the jump.
            f.jump = shift;
        } else {
            f.track.jump(shift);
        }
        here.min(there) > 0.15 * here.max(there)
    }

    /// Find where exactly the symbol is, and return what its window holds and
    /// how well the pilots in it match what they should be.
    fn align(&self, track: &mut Track, link: &Link, channel: Channel, layout: &Layout) -> (Vec<C32>, f32) {
        let spill = self.spill(link, channel);
        let strength = band_power(&link.room.h);
        let mut seen = self.observe(track.centre, track.step());
        let slip: Vec<(f32, C32, f32)> = layout
            .pilots()
            .map(|c| {
                let x = link.room.h[c] * layout.pilot(c);
                let noise = link.noise(c, layout.amp * layout.amp * strength[c / BAND_CARRIERS]);
                let omega = TAU * (FIRST_CARRIER + c) as f32 / N as f32;
                (omega, ((seen[c] - spill[c]) * x.conj()).scale(1.0 / noise), x.norm_sqr() / noise)
            })
            .collect();
        if track.correct(&slip) {
            seen = self.observe(track.centre, track.step());
        }
        let (mut both, mut wanted, mut got) = (0.0, 0.0, 0.0);
        for c in layout.pilots() {
            let (x, y) = (link.room.h[c] * layout.pilot(c), seen[c] - spill[c]);
            let weight = 1.0 / (x.norm_sqr() + link.floor[c]).max(1e-20);
            both += (y * x.conj()).re * weight;
            wanted += x.norm_sqr() * weight;
            got += y.norm_sqr() * weight;
        }
        (seen, both / (wanted * got).sqrt().max(1e-20))
    }

    /// What the previous symbol leaves ringing in the current window.
    fn spill(&self, link: &Link, channel: Channel) -> Vec<C32> {
        link.room.expect(&self.ffts, &OnAir::new(&self.ffts, &link.previous, &vec![0.0; N], &ramp(channel)))
    }

    /// Turn one window into soft bits, appended to `soft`, and learn from it
    /// what has changed in the room. `hints` are what error correction already
    /// made of the same bits.
    fn equalise(
        &self,
        link: &mut Link,
        channel: Channel,
        layout: &Layout,
        seen: &[C32],
        hints: Option<&[f32]>,
        soft: &mut Vec<f32>,
    ) -> Equalised {
        let usual = (link.error, link.uneven);
        let ramp = ramp(channel);
        let h: Vec<C32> = link.room.h.iter().map(|h| h.scale(layout.amp)).collect();
        let strength = band_power(&h);
        let mut points = vec![C32::ZERO; CARRIERS];
        let mut precision = vec![0.0f32; CARRIERS];
        let mut sent = vec![C32::ZERO; CARRIERS];
        let mut unsure = vec![0.0f32; CARRIERS];

        // Alternate between guessing the symbol and removing the smear that
        // guess implies. Each round starts from a cleaner signal.
        let mut smear = self.spill(link, channel);
        let mut guess = None;
        for _ in 0..ROUNDS {
            if let Some((_, air)) = &guess {
                smear = link.room.smear(&self.ffts, air, &sent);
            }
            let miss = |c: usize| (seen[c] - smear[c] - link.room.h[c] * layout.pilot(c)).norm_sqr();
            let misses = layout.pilots().map(miss).collect();
            link.judge(layout, &strength, misses);
            let mut bit = 0;
            for &c in &layout.active {
                let b = c / BAND_CARRIERS;
                let signal = h[c].norm_sqr().max(1e-20);
                precision[c] = signal / (link.noise(c, strength[b]) * link.uneven[b]);
                points[c] = ((seen[c] - smear[c]) * h[c].conj()).scale(1.0 / signal);
                (sent[c], unsure[c]) = if layout.is_pilot(c) {
                    (layout.pilot(c), 0.0)
                } else {
                    let bits = layout.map.0[b] as usize;
                    let hints = hints.map(|h| &h[bit..bit + bits]);
                    bit += bits;
                    let (mean, variance) = self.demapper.expect(points[c], bits, precision[c], hints);
                    (mean.scale(layout.amp), variance)
                };
            }
            let wave = synthesize(&self.ffts.one, &sent);
            let air = OnAir::new(&self.ffts, &link.previous, &wave, &ramp);
            guess = Some((wave, air));
        }
        for &c in layout.active.iter().filter(|&&c| !layout.is_pilot(c)) {
            self.demapper.soft(points[c], layout.map.0[c / BAND_CARRIERS] as usize, precision[c], soft);
        }

        // A bang, or a cut in the sound, says nothing about the room. But if it
        // does not pass, something has changed.
        let broken = link.accidents < 2 && link.error > 0.02 && link.error > SUDDEN * usual.0;
        if broken {
            link.accidents += 1;
            (link.error, link.uneven) = usual;
            if let Some((wave, _)) = guess {
                link.previous = wave;
            }
            return Equalised { points, precision, broken };
        }
        link.accidents = 0;
        let trust: Vec<f32> = (0..CARRIERS)
            .map(|c| {
                let b = c / BAND_CARRIERS;
                // A wrong guess is off by one step, not at random, so it still
                // says something: count only part of its variance as noise.
                let doubt = SELF_NOISE * strength[b] + 0.3 * unsure[c] * h[c].norm_sqr();
                if link.floor[c] > 0.0 {
                    1.0 / (link.floor[c] * link.uneven[b] + doubt)
                } else {
                    0.0
                }
            })
            .collect();
        if let Some((wave, air)) = guess {
            link.room.learn(&self.ffts, Heard { air: &air, seen, trust: &trust }, LEARN_PASSES);
            link.previous = wave;
        }
        Equalised { points, precision, broken }
    }

    fn read_header(&mut self, f: &mut Frame) -> bool {
        let channel = f.hit.channel;
        let map = ToneMap::uniform(channel.header_bands(), 2);
        self.demodulate(f, &map);
        if f.symbol < channel.header_symbols() {
            return true;
        }
        debug_assert_eq!(f.soft.len(), header::cells(channel));
        let header = Header::decode(&f.soft, &self.viterbi);
        let Some(h) = header.filter(|h| h.kind != Kind::Data || h.coding.symbols(h.count as usize) <= MAX_SYMBOLS)
        else {
            self.events.push_back(Event::Lost { channel });
            return false;
        };
        f.soft.clear();
        f.sure.clear();
        f.header = Some(h);
        f.next_index = h.first;
        self.events.push_back(Event::Header { channel, header: h });
        if h.kind != Kind::Data {
            self.finish(f);
            return false;
        }
        f.groups = h.coding.groups(h.count as usize).into();
        f.stage = Stage::Data;
        self.look_again(f, &h, &map);
        true
    }

    /// Now that the header is known for certain, and the clocks' difference is
    /// known too, measure the room once more from everything so far.
    fn look_again(&self, f: &mut Frame, h: &Header, map: &ToneMap) {
        let Some(link) = &mut f.link else { return };
        let beacon = &self.beacons[f.hit.channel as usize];
        let ramp = ramp(f.hit.channel);
        let mut waves = vec![vec![0.0; N], beacon.wave.clone()];
        for (i, bits) in h.encode(f.hit.channel).chunks_exact(map.bits_per_symbol()).enumerate() {
            waves.push(synthesize(&self.ffts.one, &fill_symbol(i, map, bits)));
        }
        let airs: Vec<OnAir> = waves.windows(2).map(|w| OnAir::new(&self.ffts, &w[0], &w[1], &ramp)).collect();
        let seen: Vec<Option<Vec<C32>>> =
            f.centres.iter().map(|c| c.map(|c| self.observe(c, f.track.step()))).collect();
        let Some(Some(first)) = seen.first() else { return };
        for passes in [5, 6] {
            let mut level = link.room.floor(&self.ffts, beacon, &airs[0], first, &f.quiet);
            let strength = band_power(&link.room.h);
            for (c, n) in level.iter_mut().enumerate().filter(|(_, n)| **n > 0.0) {
                *n += SELF_NOISE * beacon.power() * strength[c / BAND_CARRIERS];
            }
            let trust = trust(&level);
            let whole = airs.iter().zip(&seen).filter_map(|(air, seen)| Some((air, seen.as_ref()?)));
            let heard: Vec<Heard> = whole.map(|(air, seen)| Heard { air, seen, trust: &trust }).collect();
            link.room.relearn(&self.ffts, &heard, passes);
        }
        link.floor = link.room.floor(&self.ffts, beacon, &airs[0], first, &f.quiet);
        link.previous = waves.pop().unwrap_or_default();
    }

    /// Decode every group of packets whose symbols have all arrived.
    fn decode_groups(&mut self, f: &mut Frame, h: &Header) {
        let coding = &h.coding;
        let symbols = f.hit.channel.header_symbols() + coding.symbols(h.count as usize);
        while let Some(&size) = f.groups.front() {
            let len = size * coding.packet_bits();
            let last = f.groups.len() == 1;
            if f.soft.len() < f.at + len || last && f.symbol < symbols {
                return;
            }
            f.groups.pop_front();
            // The last group is followed by copies of itself up to the symbol's end.
            let span = f.at..if last { f.soft.len() } else { f.at + len };
            let order = interleaver(len);
            let place = |i: usize| order[(i - span.start) % len] as usize;

            let mut packets: Vec<Option<Box<[u8; PACKET]>>> = vec![None; size];
            let mut belief = vec![0.0f32; len];
            for round in 0..=self.replays {
                let known = packets.iter().flatten().count();
                let mut bits = vec![0.0f32; len];
                span.clone().for_each(|i| bits[place(i)] += f.soft[i]);
                let words = bits.chunks_exact(coding.packet_bits()).zip(belief.chunks_exact_mut(coding.packet_bits()));
                for (w, (word, belief)) in words.enumerate().filter(|(w, _)| packets[*w].is_none()).collect::<Vec<_>>()
                {
                    packets[w] = self.decode_packet(coding, h.session, f.next_index + w as u32, word, belief);
                }
                let good = packets.iter().flatten().count();
                span.clone().for_each(|i| f.sure[i] = belief[place(i)]);

                // Go over the symbols again with what is known now: to rescue the
                // packets that failed, and to leave the room model in good shape.
                let complete = good == size;
                if complete && last || round == self.replays || round > 0 && good == known {
                    break;
                }
                self.replay(f, coding);
                if complete {
                    break;
                }
            }

            let per_symbol = coding.map.bits_per_symbol();
            let cut = f.pending.iter().take((f.at + len).div_ceil(per_symbol)).any(|p| p.broken);
            for data in packets {
                match data {
                    Some(data) => {
                        f.ok += 1;
                        self.events.push_back(Event::Packet { session: h.session, index: f.next_index, data });
                    }
                    None if cut => f.cut += 1,
                    None => f.lost += 1,
                }
                f.next_index += 1;
            }
            // Symbols that belong entirely to finished groups are not needed any more.
            let finished = (f.at + len) / per_symbol;
            f.at = f.at + len - finished * per_symbol;
            f.pending.drain(..finished.min(f.pending.len()));
            f.soft.drain(..(finished * per_symbol).min(f.soft.len()));
            f.sure.drain(..(finished * per_symbol).min(f.sure.len()));
        }
    }

    /// Demodulate all pending symbols again, helped by `f.sure`.
    fn replay(&self, f: &mut Frame, coding: &Coding) {
        let per_symbol = coding.map.bits_per_symbol();
        let Some(mut link) = f.pending.front().map(|p| p.link.clone()) else { return };
        f.soft.clear();
        for (p, hints) in f.pending.iter_mut().zip(f.sure.chunks_exact(per_symbol)) {
            p.link = link.clone();
            let layout = Layout::new(p.symbol, &coding.map);
            self.equalise(&mut link, f.hit.channel, &layout, &p.seen, Some(hints), &mut f.soft);
        }
        f.link = Some(link);
    }

    /// `word` holds the packet's soft bits, repeats one after the other.
    /// `belief` receives what the decoder makes of each.
    fn decode_packet(
        &self,
        coding: &Coding,
        session: u32,
        index: u32,
        word: &[f32],
        belief: &mut [f32],
    ) -> Option<Box<[u8; PACKET]>> {
        let n = coding.rate.coded_bits();
        let mut llr = vec![0.0f32; n];
        for copy in word.chunks_exact(n) {
            llr.iter_mut().zip(copy).for_each(|(l, c)| *l += c);
        }
        let decoded = self.packer.code(coding.rate).decode(&llr, LDPC_ITERATIONS);
        let mut bits = decoded.bits[..INFO_BITS].to_vec();
        scramble(&mut bits, index);
        let bytes = bits_to_bytes(&bits);
        let (data, crc) = bytes.split_at(PACKET);
        let ok = packet_crc(session, index, data).to_be_bytes() == crc;
        for (b, (bit, llr)) in belief.iter_mut().zip(decoded.bits.iter().zip(&decoded.llr).cycle()) {
            *b = match (ok, bit) {
                (true, 0) => CERTAIN,
                (true, _) => -CERTAIN,
                // It failed, so it is not to be taken at its word.
                _ => 0.5 * llr,
            };
        }
        data.to_vec().into_boxed_slice().try_into().ok().filter(|_| ok)
    }

    fn finish(&mut self, f: &mut Frame) {
        let (Some(header), Some(link)) = (f.header, &f.link) else { return };
        let report = Report {
            gain: link.room.h.iter().map(|h| h.norm_sqr()).collect(),
            noise: link.floor.clone(),
            error: f.errors.0.map(|e| e / f.errors.1.max(1.0)),
            snr_db: f.snr.0 / f.snr.1.max(1.0),
            drift_ppm: -f.track.drift_ppm() as f32,
            packets_ok: f.ok,
            packets_lost: f.lost,
            packets_cut: f.cut,
        };
        // `centre` is already that of the symbol after the last one.
        let end = (f.track.centre - (N / 2 + GUARD) as f64).max(0.0) as u64;
        self.events.push_back(Event::Done { channel: f.hit.channel, header, report: Box::new(report), end });
    }
}

impl Frame {
    /// How many symbols to look at, from the current one on, to find the place
    /// again. Fewer sub-bands have fewer pilots to go by.
    fn outlook(&self) -> usize {
        let channel = self.hit.channel;
        let (carriers, symbols) = match &self.header {
            Some(h) => (h.coding.map.active_carriers(), h.coding.symbols(h.count as usize)),
            None => (channel.header_bands().len() * BAND_CARRIERS, 0),
        };
        let left = channel.header_symbols() + symbols - self.symbol;
        800usize.div_ceil(carriers.max(1)).clamp(2, 4).min(left).max(1)
    }
}

impl Link {
    /// How well the pilots should match if there is nothing but noise.
    fn likely_fit(&self, layout: &Layout) -> f32 {
        let (mut sum, mut count) = (0.0, 1e-9);
        for c in layout.pilots() {
            let signal = self.room.h[c].norm_sqr() * layout.amp * layout.amp;
            sum += signal / (signal + self.floor[c]).max(1e-20);
            count += 1.0;
        }
        (sum / count).sqrt()
    }

    /// Expected noise on a carrier in a sub-band of the given signal power.
    fn noise(&self, c: usize, strength: f32) -> f32 {
        self.floor[c] + self.error * strength + 1e-20
    }

    /// Estimate errors from how far the pilots are off. `miss` is a pilot's
    /// squared error.
    fn judge(&mut self, layout: &Layout, strength: &[f32; BANDS], miss: Vec<f32>) {
        // One figure for the error that grows with the signal ...
        let (mut sum, mut weight) = (4.0 * self.error, 4.0);
        let pilots = || layout.pilots().zip(&miss);
        for (c, miss) in pilots() {
            let signal = strength[c / BAND_CARRIERS];
            let w = signal / (signal + self.floor[c]);
            sum += w * (miss - self.floor[c]) / signal.max(1e-20);
            weight += w;
        }
        self.error = (sum / weight).max(SELF_NOISE);
        // ... and how each part of the spectrum differs from it.
        let mut ratio = [(0.0f32, 0.0f32); BANDS];
        for (c, miss) in pilots() {
            let r = &mut ratio[c / BAND_CARRIERS];
            r.0 += miss / self.noise(c, strength[c / BAND_CARRIERS]);
            r.1 += 1.0;
        }
        for b in 0..BANDS {
            let near = b.saturating_sub(1)..(b + 2).min(BANDS);
            let (sum, count) = ratio[near].iter().fold((0.0, 0.0), |a, r| (a.0 + r.0, a.1 + r.1));
            self.uneven[b] = (sum + 5.0) / (count + 5.0);
        }
    }
}

impl Layout {
    fn new(symbol: usize, map: &ToneMap) -> Self {
        Layout {
            map: *map,
            amp: map.amplitude(),
            active: (0..CARRIERS).filter(|c| map.0[c / BAND_CARRIERS] > 0).collect(),
            quads: pilot_quadrants(symbol),
            symbol,
        }
    }

    fn is_pilot(&self, c: usize) -> bool {
        is_pilot(self.symbol, c)
    }

    fn pilots(&self) -> impl Iterator<Item = usize> + '_ {
        self.active.iter().copied().filter(|&c| self.is_pilot(c))
    }

    /// The pilot that carrier `c` carries.
    fn pilot(&self, c: usize) -> C32 {
        pilot(self.quads[c]).scale(self.amp)
    }
}

/// Average power of each sub-band's carriers.
fn band_power(h: &[C32]) -> [f32; BANDS] {
    std::array::from_fn(|b| {
        h[b * BAND_CARRIERS..][..BAND_CARRIERS].iter().map(|h| h.norm_sqr()).sum::<f32>() / BAND_CARRIERS as f32
    })
}
