//! How fast a link gets once two phones have heard each other, by distance.
//! Every scene is a different simulated room. The first frame is sent slowly,
//! the next two as the planner suggests.
//!
//! Run: cargo run --release --example speed [shake] [noise dB] [caution dB]

use sedov_core::ldpc::Rate;
use sedov_core::phy::{header::*, plan, rx::*, tx::*, *};
use sedov_core::rng::Rng;
use sedov_core::sim::Scene;

struct Run {
    coding: Coding,
    ok: u32,
    sent: u32,
    seconds: f64,
    report: Option<Report>,
}

fn run(tx: &Transmitter, scene: &Scene, coding: Coding, symbols: usize) -> Run {
    let mut rng = Rng::new(scene.seed);
    let sent = (symbols * coding.map.bits_per_symbol() / coding.packet_bits()).clamp(1, 250);
    let packets: Vec<[u8; PACKET]> = (0..sent).map(|_| std::array::from_fn(|_| rng.next_u32() as u8)).collect();
    let header = Header {
        kind: Kind::Data,
        window: Window::None,
        session: 7,
        coding,
        first: 0,
        count: sent as u16,
        blocks: sent as u16,
        pad: 0,
    };
    let sound = tx.frame(Channel::Audible, &header, &packets);
    let mut rx = Receiver::new();
    rx.push(&scene.transmit(&sound));
    let (mut ok, mut report) = (0, None);
    while let Some(e) = rx.poll() {
        match e {
            Event::Packet { index, data, .. } => ok += (packets[index as usize] == *data) as u32,
            Event::Done { report: r, .. } => report = Some(*r),
            _ => {}
        }
    }
    Run { coding, ok, sent: sent as u32, seconds: sound.len() as f64 / SAMPLE_RATE, report }
}

fn main() {
    let arg = |n: usize, d: f64| std::env::args().nth(n).and_then(|s| s.parse().ok()).unwrap_or(d);
    let (shake, noise, caution) = (arg(1, 1.0), arg(2, 40.0), arg(3, 0.0) as f32);
    println!("hands {shake}, noise {noise} dB. Per frame: planned bytes/s, packets delivered, net bytes/s");
    let only: Option<f64> = std::env::var("DIST").ok().and_then(|s| s.parse().ok());
    for d in [0.05, 0.15, 0.4, 1.0, 2.5].into_iter().filter(|d| only.is_none_or(|o| o == *d)) {
        let runs: Vec<Vec<Run>> = std::thread::scope(|sc| {
            let rooms: Vec<_> = (0..28u64)
                .map(|seed| {
                    sc.spawn(move || {
                        let tx = Transmitter::new();
                        let scene = Scene { shake, noise_db: noise, ..Scene::home(d, seed) };
                        let opening = Coding { map: ToneMap::uniform(0..BANDS, 2), rate: Rate::Half, repeat: 1 };
                        let mut runs = vec![run(&tx, &scene, opening, 5)];
                        for _ in 0..2 {
                            let last = &runs[runs.len() - 1];
                            let coding = last.report.as_ref().map_or(plan::safest(Channel::Audible), |r| {
                                plan::choose(r, &last.coding, Channel::Audible, caution)
                            });
                            runs.push(run(&tx, &scene, coding, 16));
                        }
                        runs
                    })
                })
                .collect();
            rooms.into_iter().map(|h| h.join().unwrap()).collect()
        });
        print!("{d:5} m");
        for frame in 0..3 {
            let r: Vec<&Run> = runs.iter().map(|v| &v[frame]).collect();
            let n = r.len() as f64;
            let planned = r.iter().map(|r| r.coding.bytes_per_second()).sum::<f64>() / n;
            let (ok, sent) = r.iter().fold((0, 0), |a, r| (a.0 + r.ok, a.1 + r.sent));
            let net = r.iter().map(|r| r.ok as f64 * PACKET as f64 / r.seconds).sum::<f64>() / n;
            print!("  | {planned:6.0} {:4.0}% {net:6.0}", 100.0 * ok as f64 / sent as f64);
        }
        println!();
    }
}
