//! The core, as the web app sees it: a handful of plain functions.
//!
//! Data goes in through a shared buffer (`reserve`, fill, call) and comes out
//! the same way (call, then read `output`). Numbers that belong to an event
//! are left in `numbers`. There is no glue code to keep in step with a tool,
//! and nothing to load but the module itself.

use sedov_core::dsp::Resampler;
use sedov_core::parcel::{Kind, Parcel};
use sedov_core::phy::{Channel, BANDS, BAND_CARRIERS, CARRIERS, SAMPLE_RATE};
use sedov_core::station::{self, Event, Progress, Setup, Station};
use sedov_core::{picture, station::MAX_CONTENT};
use std::cell::RefCell;

struct Phone {
    station: Station,
    ears: Resampler,
    out_rate: f64,
}

#[derive(Default)]
struct Shared {
    input: Vec<u8>,
    output: Vec<u8>,
    sound: Vec<f32>,
    numbers: [f64; 8],
}

thread_local! {
    static PHONE: RefCell<Option<Phone>> = const { RefCell::new(None) };
    static SHARED: RefCell<Shared> = RefCell::new(Shared::default());
}

fn shared<T>(f: impl FnOnce(&mut Shared) -> T) -> T {
    SHARED.with(|s| f(&mut s.borrow_mut()))
}

fn phone<T: Default>(f: impl FnOnce(&mut Phone) -> T) -> T {
    PHONE.with(|p| p.borrow_mut().as_mut().map(f).unwrap_or_default())
}

/// Replace the output and return its length.
fn reply(bytes: Vec<u8>) -> usize {
    shared(|s| {
        s.output = bytes;
        s.output.len()
    })
}

fn input(len: usize) -> Vec<u8> {
    shared(|s| s.input[..len.min(s.input.len())].to_vec())
}

fn set_numbers(n: &[f64]) {
    shared(|s| {
        s.numbers = [0.0; 8];
        s.numbers[..n.len()].copy_from_slice(n);
    });
}

// ---- buffers ----

/// Room for `len` bytes of input. Aligned for floats.
#[no_mangle]
pub extern "C" fn reserve(len: usize) -> *mut u8 {
    shared(|s| {
        s.input.clear();
        s.input.resize(len + 8, 0);
        s.input.as_mut_ptr()
    })
}

#[no_mangle]
pub extern "C" fn output() -> *const u8 {
    shared(|s| s.output.as_ptr())
}

#[no_mangle]
pub extern "C" fn sound() -> *const f32 {
    shared(|s| s.sound.as_ptr())
}

#[no_mangle]
pub extern "C" fn numbers() -> *const f64 {
    shared(|s| s.numbers.as_ptr())
}

// ---- the phone ----

/// Start over, with the sample rates of this device's microphone and speaker.
#[no_mangle]
pub extern "C" fn power_on(seed: f64, in_rate: f64, out_rate: f64) {
    std::panic::set_hook(Box::new(|info| {
        let text = info.to_string();
        SHARED.with(|s| {
            if let Ok(mut s) = s.try_borrow_mut() {
                s.output = text.into_bytes();
            }
        });
    }));
    PHONE.with(|p| {
        *p.borrow_mut() = Some(Phone {
            station: Station::new(seed.to_bits()),
            ears: Resampler::new(in_rate, SAMPLE_RATE),
            out_rate,
        });
    });
}

/// The microphone was reopened, perhaps at another rate.
#[no_mangle]
pub extern "C" fn new_ears(in_rate: f64) {
    phone(|p| p.ears = Resampler::new(in_rate, SAMPLE_RATE));
}

#[no_mangle]
pub extern "C" fn configure(silent: u32, broadcast: u32, deaf_for: f64) {
    phone(|p| p.station.configure(setup(silent, broadcast, deaf_for)));
}

fn setup(silent: u32, broadcast: u32, deaf_for: f64) -> Setup {
    let channel = if silent != 0 { Channel::Silent } else { Channel::Audible };
    Setup { channel, broadcast: broadcast != 0, deaf_for }
}

/// How hard to try when something does not decode: 0 to 3.
#[no_mangle]
pub extern "C" fn set_effort(replays: usize) {
    phone(|p| p.station.set_effort(replays));
}

/// `count` samples from the microphone are in the input.
#[no_mangle]
pub extern "C" fn hear(count: usize, now: f64) {
    let samples: Vec<f32> = shared(|s| {
        s.input.chunks_exact(4).take(count).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect()
    });
    phone(|p| {
        let mut at_48k = Vec::with_capacity(2 * count);
        p.ears.process(&samples, &mut at_48k);
        p.station.hear(&at_48k, now);
    });
}

/// Returns how many samples there are to play now, usually none. Follow up
/// with `played` once they are over.
#[no_mangle]
pub extern "C" fn tick(now: f64) -> usize {
    let sound = phone(|p| p.station.tick(now).map(|s| Resampler::convert(&s, SAMPLE_RATE, p.out_rate)));
    sound.map_or(0, |v| {
        shared(|s| {
            s.sound = v;
            s.sound.len()
        })
    })
}

#[no_mangle]
pub extern "C" fn played(now: f64) {
    phone(|p| p.station.played(now));
}

/// Send the parcel of `len` bytes in the input. Returns its session.
#[no_mangle]
pub extern "C" fn send(len: usize, now: f64) -> u32 {
    let content = input(len);
    if content.is_empty() || content.len() > MAX_CONTENT {
        return u32::MAX;
    }
    phone(|p| p.station.send(&content, now))
}

#[no_mangle]
pub extern "C" fn cancel() {
    phone(|p| p.station.cancel());
}

#[no_mangle]
pub extern "C" fn forget(session: u32) {
    phone(|p| p.station.forget(session));
}

#[no_mangle]
pub extern "C" fn hearing() -> u32 {
    phone(|p| p.station.hearing() as u32)
}

/// Next event, 0 if there is none:
/// 1 noticed, 2 symbol, 3 receiving, 4 received (content in the output),
/// 5 repeated, 6 stalled, 7 sending, 8 delivered, 9 unanswered.
/// Numbers: session, have, blocks, bytes, speed, quality.
#[no_mangle]
pub extern "C" fn next_event() -> u32 {
    let Some(e) = phone(|p| p.station.poll()) else { return 0 };
    let progress = |p: &Progress| {
        set_numbers(&[
            p.session as f64,
            p.have as f64,
            p.blocks as f64,
            p.bytes as f64,
            p.speed as f64,
            p.quality as f64,
        ]);
    };
    let about = |session: u32| set_numbers(&[session as f64]);
    match e {
        Event::Noticed => 1,
        Event::Symbol => 2,
        Event::Receiving(p) => {
            progress(&p);
            3
        }
        Event::Received { session, content } => {
            set_numbers(&[session as f64, 0.0, 0.0, content.len() as f64]);
            reply(content);
            4
        }
        Event::Repeated { session } => {
            about(session);
            5
        }
        Event::Stalled { session } => {
            about(session);
            6
        }
        Event::Sending(p) => {
            progress(&p);
            7
        }
        Event::Delivered { session } => {
            about(session);
            8
        }
        Event::Unanswered { session } => {
            about(session);
            9
        }
    }
}

/// Something still arriving, from its beginning up to the first gap.
#[no_mangle]
pub extern "C" fn start_of(session: u32) -> usize {
    phone(|p| p.station.start_of(session)).map_or(0, reply)
}

/// Sizes of the parts of [`view`].
const ECHO: usize = 160;
const POINTS: usize = 408;

/// What the receiver sees, as floats: signal quality of each of the 34
/// sub-bands in dB, bits per carrier of each, the room's echo (160 values of
/// 0.33 ms each, in dB below the loudest), and up to 408 demodulated points as
/// pairs. Returns the number of floats.
#[no_mangle]
pub extern "C" fn view() -> usize {
    let floats = phone(|p| {
        let v = p.station.view();
        let mut out: Vec<f32> = v.snr_db.to_vec();
        out.extend(v.map.0.iter().map(|&b| b as f32));
        let peaks: Vec<f32> =
            v.echo.chunks(16).take(ECHO).map(|c| c.iter().fold(0.0f32, |m, t| m.max(t.abs()))).collect();
        let top = peaks.iter().copied().fold(1e-9, f32::max);
        out.extend(peaks.iter().map(|p| 20.0 * (p / top).max(1e-3).log10()));
        let step = CARRIERS / POINTS;
        for c in (0..CARRIERS).step_by(step).filter(|c| v.map.0[c / BAND_CARRIERS] > 0) {
            out.extend([v.points[c].re, v.points[c].im]);
        }
        out
    });
    debug_assert!(floats.is_empty() || floats.len() >= 2 * BANDS + ECHO);
    let count = floats.len();
    reply(floats.iter().flat_map(|f| f.to_le_bytes()).collect());
    count
}

/// Bits per carrier in each of the 34 sub-bands of what is being sent, as
/// bytes in the output. Returns their number.
#[no_mangle]
pub extern "C" fn sending_map() -> usize {
    reply(phone(|p| p.station.coding().map(|c| c.map.0.to_vec()).unwrap_or_default()))
}

/// Seconds it takes to deliver `bytes` at `speed` bytes per second.
#[no_mangle]
pub extern "C" fn estimate(bytes: usize, speed: f64, silent: u32, broadcast: u32, deaf_for: f64) -> f64 {
    station::estimate(bytes, speed, &setup(silent, broadcast, deaf_for))
}

// ---- parcels and pictures ----

/// Input: name, type, preview and body, one after the other. Kinds are 0
/// text, 1 file, 2 picture. Returns the length of the sealed parcel.
#[no_mangle]
pub extern "C" fn seal(kind: u32, name: usize, mime: usize, preview: usize, body: usize) -> usize {
    let all = input(name + mime + preview + body);
    let (n, rest) = all.split_at(name);
    let (m, rest) = rest.split_at(mime);
    let (p, b) = rest.split_at(preview);
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let kind = [Kind::Text, Kind::File, Kind::Picture][kind.min(2) as usize];
    reply(Parcel { kind, name: text(n), mime: text(m), preview: p.to_vec(), body: b.to_vec() }.seal())
}

/// Open the first `len` bytes of a parcel of `total`. Returns 0 if nothing can
/// be told, or 1. The output holds name, type, preview and body one after the
/// other; numbers are the kind, their four lengths, and the whole body's size.
#[no_mangle]
pub extern "C" fn open(len: usize, total: usize) -> u32 {
    let Some(o) = Parcel::open(&input(len), total) else { return 0 };
    let p = o.parcel;
    set_numbers(&[
        p.kind as u32 as f64,
        p.name.len() as f64,
        p.mime.len() as f64,
        p.preview.len() as f64,
        p.body.len() as f64,
        o.size as f64,
    ]);
    reply([p.name.as_bytes(), p.mime.as_bytes(), &p.preview, &p.body].concat());
    1
}

#[no_mangle]
pub extern "C" fn encode_picture(width: usize, height: usize, budget: usize) -> usize {
    let rgba = input(4 * width * height);
    if width == 0 || height == 0 || width.max(height) > picture::MAX_SIDE || rgba.len() != 4 * width * height {
        return 0;
    }
    reply(picture::encode(&rgba, width, height, budget))
}

/// Returns the number of bytes in the output, four per pixel; numbers are
/// width and height.
#[no_mangle]
pub extern "C" fn decode_picture(len: usize) -> usize {
    let Some(p) = picture::decode(&input(len)) else { return 0 };
    set_numbers(&[p.width as f64, p.height as f64]);
    reply(p.rgba)
}
