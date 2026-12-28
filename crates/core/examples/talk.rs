//! Whole transfers between two phones, played out in simulated rooms.
//!
//! Run: cargo run --release --example talk [bytes] [shake] [noise dB] [seconds an iPhone needs to reopen its microphone]

use sedov_core::phy::Channel;
use sedov_core::rng::Rng;
use sedov_core::sim::{Conversation, Scene};
use sedov_core::station::{Event, Setup};

fn main() {
    let arg = |n: usize, d: f64| std::env::args().nth(n).and_then(|s| s.parse().ok()).unwrap_or(d);
    let (bytes, shake, noise, deaf) = (arg(1, 40_000.0) as usize, arg(2, 1.0), arg(3, 40.0), arg(4, 0.0));
    let log = std::env::var("LOG").is_ok();
    let stutter: f64 = std::env::var("STUTTER").ok().and_then(|s| s.parse().ok()).unwrap_or(0.0);
    let first: u64 = std::env::var("ROOM").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    println!("{bytes} bytes, hands {shake}, noise {noise} dB, microphone reopens in {deaf} s");
    println!("distance  arrived   seconds until it is there (middle, worst)   confirmed   bytes/s overall");
    let only: Option<f64> = std::env::var("DIST").ok().and_then(|s| s.parse().ok());
    let seeds = std::env::var("ROOMS").ok().and_then(|s| s.parse().ok()).unwrap_or(if log { 1 } else { 24 });
    for d in [0.05, 0.15, 0.4, 1.0, 2.5].into_iter().filter(|d| only.is_none_or(|o| o == *d)) {
        let runs: Vec<(Option<f64>, Option<f64>)> = std::thread::scope(|sc| {
            let all: Vec<_> = (first..first + seeds)
                .map(|seed| {
                    sc.spawn(move || {
                        let mut rng = Rng::new(seed);
                        let content: Vec<u8> = (0..bytes).map(|_| rng.next_u32() as u8).collect();
                        let mut talk = Conversation::new(Scene { shake, noise_db: noise, ..Scene::home(d, seed) });
                        talk.deaf_for = [deaf; 2];
                        talk.stutter = stutter;
                        let channel = if std::env::var("SILENT").is_ok() { Channel::Silent } else { Channel::Audible };
                        let setup = Setup { deaf_for: deaf, channel, ..Setup::default() };
                        talk.phones.iter_mut().for_each(|p| p.configure(setup));
                        for _ in 0..20 {
                            talk.step();
                        }
                        let start = talk.now;
                        talk.phones[0].send(&content, start);
                        let (mut there, mut known) = (None, None);
                        while talk.now - start < 60.0 + bytes as f64 / 500.0 && (there.is_none() || known.is_none()) {
                            let events = talk.step();
                            for (who, list) in events.iter().enumerate() {
                                for e in list {
                                    let t = talk.now - start;
                                    match e {
                                        Event::Received { content: c, .. } => {
                                            assert!(*c == content);
                                            there = there.or(Some(t));
                                        }
                                        Event::Delivered { .. } => known = Some(t),
                                        Event::Unanswered { .. } => known = Some(f64::INFINITY),
                                        _ => {}
                                    }
                                    if log && !matches!(e, Event::Symbol | Event::Received { .. }) {
                                        println!("{t:6.2} {} {e:?}", ["sender  ", "receiver"][who]);
                                    }
                                }
                            }
                            if known == Some(f64::INFINITY) {
                                break;
                            }
                        }
                        (there, known.filter(|k| k.is_finite()))
                    })
                })
                .collect();
            all.into_iter().map(|h| h.join().unwrap()).collect()
        });
        if std::env::var("EACH").is_ok() {
            runs.iter().enumerate().for_each(|(i, r)| print!("{}:{:.1} ", first + i as u64, r.0.unwrap_or(f64::NAN)));
            println!();
        }
        let mut there: Vec<f64> = runs.iter().filter_map(|r| r.0).collect();
        let mut known: Vec<f64> = runs.iter().filter_map(|r| r.1).collect();
        there.sort_by(f64::total_cmp);
        known.sort_by(f64::total_cmp);
        let mid = |v: &[f64]| v.get(v.len() / 2).copied().unwrap_or(f64::NAN);
        println!(
            "{d:5} m   {:3}/{}   {:8.2} {:8.2} {:29} {:9.2} {:13.0}",
            there.len(),
            seeds,
            mid(&there),
            there.last().unwrap_or(&f64::NAN),
            "",
            mid(&known),
            bytes as f64 / mid(&there)
        );
    }
}
