//! Size of files after packing. Usage: squeeze FILE...
use sedov_core::pack::{pack, unpack};
use std::time::Instant;
fn main() {
    for f in std::env::args().skip(1) {
        let data = std::fs::read(&f).unwrap();
        let t = Instant::now();
        let p = pack(&data);
        let took = t.elapsed().as_secs_f64();
        assert!(unpack(&p, data.len(), true) == data);
        println!("{} {} {:.2}", data.len(), p.len(), data.len() as f64 / took / 1e6);
    }
}
