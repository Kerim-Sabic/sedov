//! How much computing time the receiver needs, next to real time.
use sedov_core::ldpc::Rate;
use sedov_core::phy::{header::*, rx::*, tx::*, *};
use sedov_core::rng::Rng;
use sedov_core::sim::Scene;
use std::time::Instant;

fn main() {
    let tx = Transmitter::new();
    for (name, bits, rate, d) in [
        ("QPSK 1/2", 2, Rate::Half, 0.4),
        ("64QAM 3/4", 6, Rate::ThreeQuarters, 0.05),
        ("256QAM 5/6", 8, Rate::FiveSixths, 0.05),
    ] {
        for shake in [0.0, 1.0] {
            let scene = Scene { shake, ..Scene::home(d, 3) };
            let coding = Coding { map: ToneMap::uniform(0..BANDS, bits), rate, repeat: 1 };
            let count = (24 * coding.map.bits_per_symbol() / coding.packet_bits()).min(250);
            let mut rng = Rng::new(1);
            let packets: Vec<[u8; PACKET]> =
                (0..count).map(|_| std::array::from_fn(|_| rng.next_u32() as u8)).collect();
            let h = Header {
                kind: Kind::Data,
                window: Window::None,
                session: 7,
                coding,
                first: 0,
                count: count as u16,
                blocks: count as u16,
                pad: 0,
            };
            let t = Instant::now();
            let sound = tx.frame(Channel::Audible, &h, &packets);
            let made = t.elapsed().as_secs_f64();
            let heard = scene.transmit(&sound);
            let mut rx = Receiver::new();
            let t = Instant::now();
            let (mut worst, mut ok) = (0.0f64, 0);
            for c in heard.chunks(960) {
                let t = Instant::now();
                rx.push(c);
                worst = worst.max(t.elapsed().as_secs_f64());
                while let Some(e) = rx.poll() {
                    ok += matches!(e, Event::Packet { .. }) as usize;
                }
            }
            let took = t.elapsed().as_secs_f64();
            let secs = heard.len() as f64 / SAMPLE_RATE;
            println!("{name:10} shake {shake}: made in {:5.1} ms; heard {secs:.2} s in {:6.1} ms = {:4.1}% of real time, longest pause {:5.1} ms, {ok}/{count}", made * 1e3, took * 1e3, 100.0 * took / secs, worst * 1e3);
        }
    }
    let t = Instant::now();
    let mut rx = Receiver::new();
    let mut rng = Rng::new(5);
    let noise: Vec<f32> = (0..480_000).map(|_| rng.gauss() as f32 * 0.01).collect();
    noise.chunks(960).for_each(|c| rx.push(c));
    println!("idle: {:.1}% of real time", t.elapsed().as_secs_f64() * 10.0);
}
