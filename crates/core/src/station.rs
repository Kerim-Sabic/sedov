//! One phone's side of the conversation.
//!
//! Whoever has something to send plays a frame, stops, and listens. Whoever
//! hears it answers with what is still missing and how to send it: how dense,
//! how careful, on which frequencies. So the very second frame already fits
//! the room, and every answer keeps up with how the phones are held.
//!
//! Nothing here touches a speaker, a microphone or a clock. The app feeds in
//! sound and time, and plays what comes out.

use crate::crc::crc32;
use crate::fountain::{Block, Decoder, Encoder};
use crate::ldpc::Rate;
use crate::phy::header::{Header, Kind, Window};
use crate::phy::rx::{self, Receiver, View};
use crate::phy::tx::Transmitter;
use crate::phy::{frame_seconds, plan, Channel, Coding, ToneMap, PACKET};
use crate::rng::Rng;
use std::collections::VecDeque;

/// Longest content, in bytes.
pub const MAX_CONTENT: usize = u16::MAX as usize * PACKET;

/// Seconds to wait for an answer to begin before speaking again.
const PATIENCE: f64 = 1.5;
/// Seconds of silence after which a phone asks for the rest by itself.
const NAG: f64 = 2.6;
/// Content of up to this many packets is sent in one go: by the time the
/// answer to a first try had come, it would be over anyway.
const SHORT: u32 = 14;
/// Data symbols in the first frame of anything longer.
const OPENING: usize = 5;

/// How this phone talks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Setup {
    pub channel: Channel,
    /// Talk to everyone in earshot, without waiting for answers.
    pub broadcast: bool,
    /// Seconds until this phone can listen after it has played a sound.
    pub deaf_for: f64,
}

impl Default for Setup {
    fn default() -> Self {
        Setup { channel: Channel::Audible, broadcast: false, deaf_for: 0.0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    pub session: u32,
    /// Packets that have arrived, and packets in total.
    pub have: u32,
    pub blocks: u32,
    /// Size of the content in bytes.
    pub bytes: u32,
    /// Bytes per second while a frame is playing.
    pub speed: f32,
    /// Signal quality in dB.
    pub quality: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Somebody nearby is sending; more follows if it can be read.
    Noticed,
    /// One more symbol was demodulated; see [`Station::view`].
    Symbol,
    Receiving(Progress),
    Received {
        session: u32,
        content: Vec<u8>,
    },
    /// Somebody is sending what is already here.
    Repeated {
        session: u32,
    },
    /// The sender went quiet before everything had arrived.
    Stalled {
        session: u32,
    },
    Sending(Progress),
    Delivered {
        session: u32,
    },
    /// Nobody answers.
    Unanswered {
        session: u32,
    },
}

struct Outgoing {
    session: u32,
    encoder: Encoder,
    /// Unused bytes in the last packet.
    pad: u8,
    setup: Setup,
    /// Packet to send next.
    next: u32,
    /// Packets the other side still needs, as far as known.
    needed: u32,
    /// Packets in the last frame.
    sent: u32,
    coding: Coding,
    /// Most data symbols in a frame.
    limit: usize,
    /// Whether anybody has ever answered.
    met: bool,
    /// Frames in a row that nobody answered.
    silence: u32,
    quality: f32,
    phase: Phase,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    /// Next frame goes out at this time.
    Ready(f64),
    Talking,
    /// Listening for an answer until this time.
    Waiting(f64),
    /// Delivered or given up. Kept for a while, as someone else may need more.
    Over,
}

struct Incoming {
    decoder: Decoder,
    bytes: usize,
    channel: Channel,
    /// What to recommend for the next frame, and how careful to be about it.
    coding: Coding,
    caution: f32,
    quality: f32,
    speed: f32,
    /// When to ask for the rest if nothing more comes.
    nag_at: f64,
    nags: u32,
}

struct Answer {
    session: u32,
    at: f64,
    channel: Channel,
}

pub struct Station {
    rx: Receiver,
    tx: Transmitter,
    setup: Setup,
    now: f64,
    /// Playing a sound right now, so deaf to others.
    talking: bool,
    outgoing: Option<Outgoing>,
    /// Session to tell others to stop asking for.
    stop: Option<(u32, Channel)>,
    incoming: Vec<(u32, Incoming)>,
    /// Sessions received completely, with their packet counts.
    finished: VecDeque<(u32, u32)>,
    answer: Option<Answer>,
    /// Someone else has the floor until this time.
    hold: f64,
    /// Coding that worked last, and when.
    warm: Option<(Coding, Channel, f64)>,
    events: VecDeque<Event>,
    rng: Rng,
}

/// Name of a piece of content: the same content is always the same session, so
/// sending it again after an interruption goes on where it stopped.
pub fn session_of(content: &[u8]) -> u32 {
    let c = crc32(content);
    (c ^ c >> 24) & 0xFF_FFFF
}

/// Coding for the first frame to someone we know nothing about, or the first
/// few if nobody answers.
fn opening(channel: Channel, tries: u32) -> Coding {
    let repeat = match tries {
        0 => 1,
        1 => 2,
        2 => 4,
        _ => return plan::safest(channel),
    };
    Coding { map: ToneMap::uniform(channel.beacon_bands(), 2), rate: Rate::Half, repeat }
}

impl Station {
    /// `seed` makes phones behave differently, so that two of them do not keep
    /// talking at the same time.
    pub fn new(seed: u64) -> Self {
        Station {
            rx: Receiver::new(),
            tx: Transmitter::new(),
            setup: Setup::default(),
            now: 0.0,
            talking: false,
            outgoing: None,
            stop: None,
            incoming: Vec::new(),
            finished: VecDeque::new(),
            answer: None,
            hold: 0.0,
            warm: None,
            events: VecDeque::new(),
            rng: Rng::new(seed),
        }
    }

    /// Channel and audience change with the next thing sent, `deaf_for` at once.
    pub fn configure(&mut self, setup: Setup) {
        self.setup = setup;
    }

    /// See [`Receiver::set_effort`].
    pub fn set_effort(&mut self, replays: usize) {
        self.rx.set_effort(replays);
    }

    pub fn poll(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    /// The latest demodulated symbol, for display.
    pub fn view(&self) -> &View {
        self.rx.view()
    }

    /// How the next frame goes out, or the last one went.
    pub fn coding(&self) -> Option<&Coding> {
        self.outgoing.as_ref().map(|o| &o.coding)
    }

    /// Whether another phone is being heard right now.
    pub fn hearing(&self) -> bool {
        self.rx.busy()
    }

    /// Start sending. Returns the content's session.
    pub fn send(&mut self, content: &[u8], now: f64) -> u32 {
        assert!(!content.is_empty() && content.len() <= MAX_CONTENT);
        self.now = now;
        let session = session_of(content);
        let encoder = Encoder::new(session, content);
        let blocks = encoder.count() as u32;
        let channel = self.setup.channel;
        let recent = self.warm.filter(|w| w.1 == channel && now - w.2 < 20.0 && !self.setup.broadcast);
        // Tiny content is over before anyone could advise on it: play it safe.
        let tries = (blocks <= 2 || self.setup.broadcast) as u32;
        self.outgoing = Some(Outgoing {
            session,
            pad: (blocks as usize * PACKET - content.len()) as u8,
            setup: self.setup,
            next: 0,
            needed: blocks,
            sent: 0,
            coding: recent.filter(|_| blocks > 2).map_or(opening(channel, tries), |w| w.0),
            limit: if recent.is_some() || self.setup.broadcast { 36 } else { OPENING },
            met: false,
            silence: 0,
            quality: 0.0,
            phase: Phase::Ready(now),
            encoder,
        });
        self.report_sending();
        session
    }

    /// Stop sending. The app should cut off the sound being played, too.
    pub fn cancel(&mut self) {
        if let Some(o) = self.outgoing.take() {
            if o.phase != Phase::Over && (o.met || o.setup.broadcast) {
                self.stop = Some((o.session, o.setup.channel));
            }
        }
    }

    /// Receive this content anew if it is sent again.
    pub fn forget(&mut self, session: u32) {
        self.finished.retain(|f| f.0 != session);
        self.incoming.retain(|i| i.0 != session);
    }

    /// Something still arriving, from its beginning up to the first gap.
    pub fn start_of(&self, session: u32) -> Option<Vec<u8>> {
        let (_, i) = self.incoming.iter().find(|i| i.0 == session)?;
        let mut start = i.decoder.start();
        start.truncate(i.bytes);
        Some(start)
    }

    /// Microphone samples at 48 kHz, in chunks of any size.
    pub fn hear(&mut self, samples: &[f32], now: f64) {
        self.now = now;
        if self.talking {
            return;
        }
        self.rx.push(samples);
        while let Some(e) = self.rx.poll() {
            self.on(e);
        }
    }

    /// The sound from [`Station::tick`] is over.
    pub fn played(&mut self, now: f64) {
        self.now = now;
        self.talking = false;
        self.rx.reset();
        let deaf_for = self.setup.deaf_for;
        if let Some(o) = self.outgoing.as_mut().filter(|o| o.phase == Phase::Talking) {
            o.phase = if o.setup.broadcast {
                Phase::Ready(now + 0.05)
            } else {
                let delay = Window::after(deaf_for).delay().unwrap_or(0.0);
                Phase::Waiting(now + delay + PATIENCE)
            };
        }
    }

    /// Call this often. Returns a sound at 48 kHz when it is time to play one.
    pub fn tick(&mut self, now: f64) -> Option<Vec<f32>> {
        self.now = now;
        if self.talking {
            return None;
        }
        if let Some((session, channel)) = self.stop.take() {
            let h = Header {
                kind: Kind::Stop,
                window: Window::None,
                session,
                coding: plan::safest(channel),
                first: 0,
                count: 0,
                blocks: 0,
                pad: 0,
            };
            return Some(self.say(channel, &h, &[]));
        }
        // It is rude to interrupt, and pointless.
        if self.rx.busy() {
            return None;
        }
        if self.answer.as_ref().is_some_and(|a| now >= a.at) {
            if let Some(a) = self.answer.take() {
                return Some(self.reply(&a));
            }
        }
        if self.answer.is_some() {
            return None;
        }
        self.nag();
        if self.answer.is_some() {
            return None;
        }
        let o = self.outgoing.as_mut()?;
        match o.phase {
            Phase::Ready(at) if now >= at.max(self.hold) => Some(self.next_frame()),
            Phase::Waiting(until) if now >= until.max(self.hold) => {
                self.unanswered();
                None
            }
            _ => None,
        }
    }

    fn say(&mut self, channel: Channel, header: &Header, packets: &[Block]) -> Vec<f32> {
        self.talking = true;
        self.tx.frame(channel, header, packets)
    }

    // ---- sending ----

    fn next_frame(&mut self) -> Vec<f32> {
        let Some(o) = self.outgoing.as_mut() else { return Vec::new() };
        let blocks = o.encoder.count() as u32;
        let symbols_per_packet = o.coding.packet_bits() as f64 / o.coding.map.bits_per_symbol() as f64;
        let fits = |symbols: f64| (symbols / symbols_per_packet) as u32;

        // A few packets more than needed save asking again for a stray loss.
        let want = o.needed + if o.met { o.needed / 32 + 1 } else { 0 };
        let brief = !o.met && o.silence == 0 && !o.setup.broadcast && blocks <= SHORT;
        let count = if brief || want <= fits(o.limit as f64 * 1.3) { want } else { fits(o.limit as f64) };
        // Nobody says what is missing, so a third more goes along with it.
        let count = if o.setup.broadcast { fits(o.limit as f64).min(blocks + blocks / 3 + 2) } else { count };
        let count = count.clamp(1, Header::MAX_COUNT as u32);
        if o.next + count > Header::MAX_INDEX {
            o.next = 0;
        }
        let packets: Vec<Block> = (o.next..o.next + count).map(|i| o.encoder.packet(i)).collect();
        let header = Header {
            kind: Kind::Data,
            window: if o.setup.broadcast { Window::None } else { Window::after(self.setup.deaf_for) },
            session: o.session,
            coding: o.coding,
            first: o.next,
            count: count as u16,
            blocks: blocks as u16,
            pad: o.pad,
        };
        o.next += count;
        o.sent = count;
        o.phase = Phase::Talking;
        let channel = o.setup.channel;
        self.report_sending();
        self.say(channel, &header, &packets)
    }

    fn unanswered(&mut self) {
        let Some(o) = self.outgoing.as_mut() else { return };
        o.silence += 1;
        if o.silence > 5 {
            o.phase = Phase::Over;
            self.events.push_back(Event::Unanswered { session: o.session });
            return;
        }
        o.limit = 12;
        if o.met && o.silence < 3 {
            o.coding = plan::gentler(&o.coding);
        } else {
            o.coding = opening(o.setup.channel, o.silence);
        }
        if !o.met {
            // Most likely nobody got anything, and the start matters most.
            o.next = 0;
        }
        // If two phones spoke at once, they must not do it again.
        o.phase = Phase::Ready(self.now + self.rng.range(0.0, 0.25 * o.silence as f64));
    }

    fn answered(&mut self, h: &Header) {
        let Some(o) = self.outgoing.as_mut().filter(|o| o.session == h.session && o.phase != Phase::Talking) else {
            return;
        };
        o.silence = 0;
        o.quality = h.pad as f32;
        if h.blocks == 0 {
            if o.phase != Phase::Over {
                o.needed = 0;
                o.phase = Phase::Over;
                self.warm = Some((h.coding, o.setup.channel, self.now)).filter(|w| w.0.map != ToneMap::EMPTY);
                self.report_sending();
                self.events.push_back(Event::Delivered { session: h.session });
            }
            return;
        }
        let needed = (h.blocks as u32).min(o.encoder.count() as u32 + 64);
        if o.met && o.needed.saturating_sub(needed) < o.sent / 2 {
            o.limit = (o.limit / 2).max(8);
        } else {
            o.limit = (o.limit * 3 / 2).clamp(38, 54);
        }
        o.met = true;
        o.needed = needed;
        o.next = o.next.max(h.first);
        if h.coding.map != ToneMap::EMPTY {
            o.coding = h.coding;
            self.warm = Some((h.coding, o.setup.channel, self.now));
        }
        o.phase = Phase::Ready(self.now + h.window.delay().unwrap_or(0.04));
        self.report_sending();
    }

    fn report_sending(&mut self) {
        let Some(o) = &self.outgoing else { return };
        let blocks = o.encoder.count() as u32;
        self.events.push_back(Event::Sending(Progress {
            session: o.session,
            have: if o.setup.broadcast { o.next } else { blocks.saturating_sub(o.needed) },
            blocks,
            bytes: blocks * PACKET as u32 - o.pad as u32,
            speed: o.coding.bytes_per_second() as f32,
            quality: o.quality,
        }));
    }

    // ---- receiving ----

    fn on(&mut self, event: rx::Event) {
        match event {
            rx::Event::Beacon { .. } => self.events.push_back(Event::Noticed),
            rx::Event::Symbol => self.events.push_back(Event::Symbol),
            rx::Event::Lost { .. } => {
                // Several phones may have answered at once. Whoever they are,
                // they are there.
                if let Some(o) = self.outgoing.as_mut().filter(|o| matches!(o.phase, Phase::Waiting(_)) && o.met) {
                    o.phase = Phase::Waiting(self.now + 0.6);
                }
            }
            rx::Event::Header { channel, header } => match header.kind {
                Kind::Data => self.begin(channel, &header),
                Kind::Reply => self.answered(&header),
                Kind::Stop => {
                    // Keep what is here: it may go on later.
                    if let Some((_, i)) = self.incoming.iter_mut().find(|i| i.0 == header.session) {
                        i.nag_at = f64::INFINITY;
                        self.answer = None;
                        self.events.push_back(Event::Stalled { session: header.session });
                    }
                }
            },
            rx::Event::Packet { session, index, data } => self.packet(session, index, &data),
            rx::Event::Done { channel, header, report, .. } if header.kind == Kind::Data => {
                self.frame_over(channel, &header, &report)
            }
            rx::Event::Done { .. } => {}
        }
    }

    /// Whether we are sending this ourselves; then it is our own echo.
    fn is_ours(&self, session: u32) -> bool {
        self.outgoing.as_ref().is_some_and(|o| o.session == session && o.phase != Phase::Over)
    }

    fn begin(&mut self, channel: Channel, h: &Header) {
        if self.is_ours(h.session) {
            return;
        }
        // Whatever we wanted to say has to wait.
        self.answer = None;
        self.hold = self.now + frame_seconds(channel, h.coding.symbols(h.count as usize)) + PATIENCE;
        if self.finished.iter().any(|f| f.0 == h.session) {
            self.events.push_back(Event::Repeated { session: h.session });
            return;
        }
        let blocks = h.blocks as usize;
        let known = self.incoming.iter().position(|i| i.0 == h.session && i.1.decoder.count() == blocks);
        let mut i = match known {
            Some(at) => self.incoming.remove(at).1,
            None => {
                self.incoming.retain(|i| i.0 != h.session);
                Incoming {
                    decoder: Decoder::new(h.session, blocks),
                    bytes: blocks * PACKET - (h.pad as usize).min(PACKET - 1),
                    channel,
                    coding: h.coding,
                    // One short frame does not tell the whole story.
                    caution: 0.5,
                    quality: 0.0,
                    speed: 0.0,
                    nag_at: f64::INFINITY,
                    nags: 0,
                }
            }
        };
        i.channel = channel;
        i.speed = h.coding.bytes_per_second() as f32;
        i.nag_at = f64::INFINITY;
        i.nags = 0;
        self.incoming.push((h.session, i));
        if self.incoming.len() > 8 {
            self.incoming.remove(0);
        }
        self.report_receiving(h.session);
    }

    fn packet(&mut self, session: u32, index: u32, data: &Block) {
        let Some(at) = self.incoming.iter().position(|i| i.0 == session) else { return };
        let i = &mut self.incoming[at].1;
        i.decoder.add(index, data);
        if !i.decoder.complete() {
            self.report_receiving(session);
            return;
        }
        self.report_receiving(session);
        let (_, i) = self.incoming.remove(at);
        // Every packet had its own checksum, so this is a formality.
        let mut content = i.decoder.start();
        content.truncate(i.bytes);
        if session_of(&content) == session {
            self.finished.push_back((session, i.decoder.count() as u32));
            if self.finished.len() > 64 {
                self.finished.pop_front();
            }
            self.events.push_back(Event::Received { session, content });
        }
    }

    fn frame_over(&mut self, channel: Channel, h: &Header, report: &rx::Report) {
        if self.is_ours(h.session) {
            return;
        }
        if let Some((_, i)) = self.incoming.iter_mut().find(|i| i.0 == h.session) {
            let lost = report.packets_lost as f32 / (report.packets_ok + report.packets_lost).max(1) as f32;
            i.caution += match lost {
                l if l >= 0.5 => 3.0,
                l if l >= 0.1 => 1.5,
                l if l > 0.0 => 0.5,
                _ if report.packets_ok == 0 => 0.0,
                _ => -0.5,
            };
            i.caution = i.caution.clamp(0.0, 8.0);
            i.quality = report.snr_db;
            i.coding = plan::choose(report, &h.coding, channel, i.caution);
            if h.window != Window::None {
                i.nag_at = self.now + NAG + h.window.delay().unwrap_or(0.0) + self.rng.range(0.0, 0.5);
            }
        } else {
            // All here: advise on how to send the next thing.
            let coding = plan::choose(report, &h.coding, channel, 1.0);
            self.warm = Some((coding, channel, self.now));
        }
        self.hold = self.now;
        if let Some(delay) = h.window.delay() {
            self.answer = Some(Answer { session: h.session, at: self.now + delay, channel });
            self.hold += delay + PATIENCE;
        }
    }

    fn reply(&mut self, a: &Answer) -> Vec<f32> {
        let mut h = Header {
            kind: Kind::Reply,
            window: Window::after(self.setup.deaf_for),
            session: a.session,
            coding: self.warm.map_or(plan::safest(a.channel), |w| w.0),
            first: 0,
            count: 0,
            blocks: 0,
            pad: 0,
        };
        if let Some((_, i)) = self.incoming.iter().find(|i| i.0 == a.session) {
            let (first, count) = i.decoder.request();
            h.first = first;
            h.blocks = count.min(u16::MAX as u32) as u16;
            h.coding = i.coding;
            h.pad = i.quality.clamp(0.0, 99.0) as u8;
        }
        self.say(a.channel, &h, &[])
    }

    /// Ask for the rest of what has stopped coming.
    fn nag(&mut self) {
        let now = self.now;
        let Some((session, i)) = self.incoming.iter_mut().find(|i| now >= i.1.nag_at) else { return };
        if i.nags >= 3 {
            i.nag_at = f64::INFINITY;
            self.events.push_back(Event::Stalled { session: *session });
            return;
        }
        i.nags += 1;
        i.nag_at = now + NAG + self.rng.range(0.0, 1.0);
        self.answer = Some(Answer { session: *session, at: now, channel: i.channel });
    }

    fn report_receiving(&mut self, session: u32) {
        let Some((_, i)) = self.incoming.iter().find(|i| i.0 == session) else { return };
        self.events.push_back(Event::Receiving(Progress {
            session,
            have: i.decoder.have() as u32,
            blocks: i.decoder.count() as u32,
            bytes: i.bytes as u32,
            speed: i.speed,
            quality: i.quality,
        }));
    }
}

/// Rough time to deliver `bytes` at `speed` bytes per second, for display:
/// opening, answers in between, and a little to spare.
pub fn estimate(bytes: usize, speed: f64, setup: &Setup) -> f64 {
    let blocks = bytes.div_ceil(PACKET) as f64;
    let short = Coding { map: ToneMap::uniform(setup.channel.beacon_bands(), 2), rate: Rate::Half, repeat: 1 };
    let overhead = frame_seconds(setup.channel, 0);
    if setup.broadcast {
        let speed = opening(setup.channel, 1).bytes_per_second();
        return blocks * PACKET as f64 / speed * 1.1 + overhead;
    }
    if blocks <= SHORT as f64 {
        return overhead + blocks * PACKET as f64 / short.bytes_per_second();
    }
    let turn = 2.0 * overhead + 0.35 + Window::after(setup.deaf_for).delay().unwrap_or(0.0);
    let rest = blocks * PACKET as f64 / speed;
    frame_seconds(setup.channel, OPENING) + turn + rest + (rest / 4.0).floor() * turn
}
