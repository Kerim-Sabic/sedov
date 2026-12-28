//! Packet loss of each code on a clean Gaussian channel, to check the codes
//! perform as designed. Run: cargo run --release --example awgn

use sedov_core::{
    conv,
    ldpc::{Code, Rate, INFO_BITS},
    rng::Rng,
};
use std::time::Instant;

fn main() {
    let budget = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0.4f64);
    println!("LDPC, k = 1440, QPSK (Es/N0 dB: packet loss, average iterations)");
    for rate in Rate::ALL {
        // Shannon limit for this spectral efficiency, unconstrained input.
        let eff = 2.0 * rate.value() as f64;
        let limit = 10.0 * (2f64.powf(eff) - 1.0).log10();
        print!("  {rate:<14} limit {limit:5.2} dB |", rate = format!("{rate:?}"));
        for step in 0..7 {
            let snr = limit + 0.8 + 0.3 * step as f64;
            let threads = 28;
            let res: Vec<(u64, u64, u64)> = std::thread::scope(|sc| {
                let hs: Vec<_> = (0..threads)
                    .map(|t| {
                        sc.spawn(move || {
                            let code = Code::new(rate);
                            let mut rng = Rng::new(t * 7919 + step as u64);
                            let sigma = 10f64.powf(-snr / 20.0);
                            let (mut n, mut bad, mut it) = (0, 0, 0);
                            let start = Instant::now();
                            while start.elapsed().as_secs_f64() < budget {
                                let info: Vec<u8> = (0..INFO_BITS).map(|_| (rng.next_u32() & 1) as u8).collect();
                                let llr: Vec<f32> = code
                                    .encode(&info)
                                    .iter()
                                    .map(|&b| {
                                        let y = 1.0 - 2.0 * b as f64 + sigma * rng.gauss();
                                        (2.0 * y / (sigma * sigma)) as f32
                                    })
                                    .collect();
                                let d = code.decode(&llr, 40);
                                n += 1;
                                it += d.iterations as u64;
                                bad += (!d.ok || d.bits[..INFO_BITS] != info[..]) as u64;
                            }
                            (n, bad, it)
                        })
                    })
                    .collect();
                hs.into_iter().map(|h| h.join().unwrap()).collect()
            });
            let (n, bad, it) = res.iter().fold((0, 0, 0), |a, r| (a.0 + r.0, a.1 + r.1, a.2 + r.2));
            print!(" {snr:.1}: {:.0e} ({:.0})", bad as f64 / n as f64, it as f64 / n as f64);
        }
        println!();
    }
    println!("Header code, 184 bits (Es/N0 dB per coded bit: loss)");
    for snr in [-9.5, -9.0, -8.5, -8.0, -7.5, -7.0] {
        let res: Vec<(u64, u64, f64)> = std::thread::scope(|sc| {
            let hs: Vec<_> = (0..16u64)
                .map(|t| {
                    sc.spawn(move || {
                        let v = conv::Viterbi::new();
                        let mut rng = Rng::new(t + 99);
                        let sigma = 10f64.powf(-snr / 20.0) / 2f64.sqrt();
                        let (mut n, mut bad) = (0, 0);
                        let start = Instant::now();
                        while start.elapsed().as_secs_f64() < 2.0 * budget {
                            let info: Vec<u8> = (0..184).map(|_| (rng.next_u32() & 1) as u8).collect();
                            let llr: Vec<f32> = conv::encode(&info)
                                .iter()
                                .map(|&b| (1.0 - 2.0 * b as f64 + sigma * rng.gauss()) as f32)
                                .collect();
                            bad += (v.decode(&llr) != info) as u64;
                            n += 1;
                        }
                        (n, bad, start.elapsed().as_secs_f64())
                    })
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let (n, bad) = res.iter().fold((0, 0), |a, r| (a.0 + r.0, a.1 + r.1));
        println!("  {snr:5.1}: {:.1e}   ({:.1} ms each)", bad as f64 / n as f64, 1000.0 * res[0].2 / res[0].0 as f64);
    }
}
