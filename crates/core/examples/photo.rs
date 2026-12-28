//! Encode raw RGBA to a given size and back. Usage: photo IN.rgba WIDTH HEIGHT BYTES OUT.rgba
use sedov_core::picture::{decode, encode};
use std::time::Instant;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (w, h, n) = (a[2].parse().unwrap(), a[3].parse().unwrap(), a[4].parse().unwrap());
    let rgba = std::fs::read(&a[1]).unwrap();
    let t = Instant::now();
    let data = encode(&rgba, w, h, n);
    let made = t.elapsed();
    let t = Instant::now();
    let p = decode(&data).unwrap();
    println!(
        "{} bytes, encode {:.0} ms, decode {:.0} ms",
        data.len(),
        made.as_secs_f64() * 1e3,
        t.elapsed().as_secs_f64() * 1e3
    );
    std::fs::write(&a[5], &p.rgba).unwrap();
}
