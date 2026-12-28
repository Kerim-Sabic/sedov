//! Searches circulant shifts for the LDPC codes in `ldpc.rs`.
//!
//! The base graphs (which block touches which check) follow the well-proven
//! WLAN layouts, but the lifting sizes are ours: every rate must carry exactly
//! 1440 information bits so one packet fits any speed. New lifting sizes need
//! new shifts, and this finds them by annealing away short cycles.
//!
//! Run: cargo run --release --example design_ldpc

use sedov_core::rng::Rng;
use std::collections::HashMap;

struct Base {
    name: &'static str,
    z: i32,
    kb: usize,
    mid: usize,
    rows: &'static [&'static [usize]],
}

const BASES: [Base; 4] = [
    Base {
        name: "R12",
        z: 120,
        kb: 12,
        mid: 6,
        rows: &[
            &[0, 4, 6, 8, 10],
            &[0, 2, 4, 8, 9],
            &[0, 4, 5, 8, 9],
            &[0, 1, 4, 7, 8],
            &[0, 3, 4, 7, 8],
            &[0, 4, 6, 8, 11],
            &[0, 1, 2, 6, 8],
            &[0, 4, 5, 8, 10],
            &[0, 4, 5, 8, 11],
            &[1, 3, 4, 8, 9],
            &[0, 1, 3, 4, 10],
            &[0, 2, 4, 7, 8, 11],
        ],
    },
    Base {
        name: "R23",
        z: 90,
        kb: 16,
        mid: 4,
        rows: &[
            &[0, 1, 2, 3, 4, 11, 13, 14, 15],
            &[0, 1, 2, 3, 7, 8, 9, 10, 12],
            &[0, 1, 2, 3, 4, 5, 6, 10, 14],
            &[0, 1, 2, 3, 4, 9, 10, 12, 13],
            &[0, 1, 2, 3, 5, 6, 8, 11],
            &[0, 1, 2, 3, 4, 6, 12, 13, 14],
            &[0, 1, 2, 3, 4, 5, 7, 11, 15],
            &[0, 1, 2, 3, 4, 7, 8, 9, 15],
        ],
    },
    Base {
        name: "R34",
        z: 80,
        kb: 18,
        mid: 3,
        rows: &[
            &[0, 1, 2, 3, 4, 5, 9, 10, 11, 15, 16, 17],
            &[0, 1, 2, 3, 4, 5, 9, 10, 11, 12, 13, 15],
            &[0, 1, 2, 3, 4, 5, 6, 8, 9, 13, 14, 17],
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 12, 16, 17],
            &[0, 1, 2, 3, 4, 5, 7, 8, 10, 12, 14, 16],
            &[0, 1, 2, 3, 4, 5, 6, 7, 11, 13, 14, 15],
        ],
    },
    Base {
        name: "R56",
        z: 72,
        kb: 20,
        mid: 2,
        rows: &[
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 14, 15, 16, 17, 18],
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 14, 15, 16, 17, 18, 19],
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 15, 17, 19],
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 11, 12, 13, 14, 16, 18, 19],
        ],
    },
];

/// One closed walk: signed entries that must not sum to zero, and how bad it is if they do.
struct Walk {
    terms: Vec<(usize, i32)>,
    cost: f64,
}

fn walks(base: &Base) -> (Vec<(usize, usize)>, usize, Vec<Walk>) {
    let mb = base.rows.len();
    let mut entries: Vec<(usize, usize)> = Vec::new();
    for (r, cols) in base.rows.iter().enumerate() {
        entries.extend(cols.iter().map(|&c| (r, c)));
    }
    let free = entries.len();
    // Parity part: one weight-3 column, then a dual diagonal of identity blocks.
    for r in [0, base.mid, mb - 1] {
        entries.push((r, base.kb));
    }
    for r in 0..mb - 1 {
        entries.push((r, base.kb + 1 + r));
        entries.push((r + 1, base.kb + 1 + r));
    }
    let id: HashMap<(usize, usize), usize> = entries.iter().enumerate().map(|(i, &e)| (e, i)).collect();
    let nb = base.kb + mb;
    let mut deg = vec![0usize; nb];
    for &(_, c) in &entries {
        deg[c] += 1;
    }
    let mut by_row = vec![Vec::new(); mb];
    for &(r, c) in &entries {
        by_row[r].push(c);
    }

    let mut seen: HashMap<Vec<(usize, i32)>, f64> = HashMap::new();
    let mut path: Vec<(usize, usize)> = Vec::new(); // (row, col leaving that row)
    #[allow(clippy::too_many_arguments)]
    fn go(
        path: &mut Vec<(usize, usize)>,
        len: usize,
        mb: usize,
        by_row: &[Vec<usize>],
        id: &HashMap<(usize, usize), usize>,
        deg: &[usize],
        seen: &mut HashMap<Vec<(usize, i32)>, f64>,
    ) {
        let (row, col) = *path.last().unwrap();
        if path.len() == len {
            // Close the loop back to the starting row through `col`.
            let (r0, c0) = path[0];
            if row == r0 || col == c0 || !id.contains_key(&(r0, col)) {
                return;
            }
            let mut sum: HashMap<usize, i32> = HashMap::new();
            for i in 0..len {
                let (r, c) = path[i];
                let next = path[(i + 1) % len].0;
                *sum.entry(id[&(r, c)]).or_default() += 1;
                *sum.entry(id[&(next, c)]).or_default() -= 1;
            }
            let mut t: Vec<(usize, i32)> = sum.into_iter().filter(|x| x.1 != 0).collect();
            if t.is_empty() {
                return;
            }
            t.sort_unstable();
            if t[0].1 < 0 {
                t.iter_mut().for_each(|x| x.1 = -x.1);
            }
            // Cycles through lightly connected bits trap the decoder; weight them up.
            let ace: usize = path.iter().map(|&(_, c)| deg[c] - 2).sum();
            let cost = match len {
                2 => 1e6,
                3 => 2000.0 * (-(ace as f64) / 4.0).exp() + 2.0,
                _ => 60.0 * (-(ace as f64) / 3.0).exp(),
            };
            seen.insert(t, cost);
            return;
        }
        for r in 0..mb {
            if r == row || !id.contains_key(&(r, col)) {
                continue;
            }
            for &c in &by_row[r] {
                if c != col {
                    path.push((r, c));
                    go(path, len, mb, by_row, id, deg, seen);
                    path.pop();
                }
            }
        }
    }
    for len in 2..=4 {
        // Length-8 cycles are only worth chasing where the graph is sparse.
        if len == 4 && mb < 8 {
            continue;
        }
        for r in 0..mb {
            for &c in &by_row[r] {
                path.push((r, c));
                go(&mut path, len, mb, &by_row, &id, &deg, &mut seen);
                path.pop();
            }
        }
    }
    let list = seen.into_iter().filter(|(_, c)| *c > 0.05).map(|(terms, cost)| Walk { terms, cost }).collect();
    (entries, free, list)
}

fn anneal(
    base: &Base,
    free: usize,
    n: usize,
    walks: &[Walk],
    touch: &[Vec<u32>],
    seed: u64,
    budget: std::time::Duration,
) -> (f64, Vec<i32>) {
    let mut rng = Rng::new(seed);
    let mut s = vec![0i32; n];
    for v in s.iter_mut().take(free) {
        *v = rng.below(base.z as u32) as i32;
    }
    // Weight-3 parity column: outer two shifts equal, middle zero.
    let x = 1 + rng.below(base.z as u32 - 1) as i32;
    s[free] = x;
    s[free + 2] = x;
    let hit = |s: &[i32], w: &Walk| w.terms.iter().map(|&(e, k)| s[e] * k).sum::<i32>().rem_euclid(base.z) == 0;
    let mut cost: f64 = walks.iter().filter(|w| hit(&s, w)).map(|w| w.cost).sum();
    let (mut best, mut best_s) = (cost, s.clone());
    let start = std::time::Instant::now();
    let mut it = 0u64;
    let mut temp = 30.0;
    loop {
        if it % 512 == 0 {
            let f = start.elapsed().as_secs_f64() / budget.as_secs_f64();
            if f >= 1.0 {
                break;
            }
            temp = 30.0 * (0.002f64).powf(f);
        }
        it += 1;
        let e = rng.below(free as u32) as usize;
        let old = s[e];
        let before: f64 = touch[e].iter().map(|&i| &walks[i as usize]).filter(|w| hit(&s, w)).map(|w| w.cost).sum();
        s[e] = rng.below(base.z as u32) as i32;
        let after: f64 = touch[e].iter().map(|&i| &walks[i as usize]).filter(|w| hit(&s, w)).map(|w| w.cost).sum();
        if after <= before || rng.unit() < ((before - after) / temp).exp() {
            cost += after - before;
            if cost < best - 1e-9 {
                best = cost;
                best_s = s.clone();
            }
        } else {
            s[e] = old;
        }
    }
    (best, best_s)
}

fn main() {
    let secs: u64 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(20);
    for base in &BASES {
        let (entries, free, list) = walks(base);
        let mut touch = vec![Vec::new(); entries.len()];
        for (i, w) in list.iter().enumerate() {
            for &(e, _) in &w.terms {
                touch[e].push(i as u32);
            }
        }
        let budget = std::time::Duration::from_secs(secs);
        let (list, touch) = (&list, &touch);
        let n = entries.len();
        let threads = std::thread::available_parallelism().map_or(8, |n| n.get().saturating_sub(4).max(1));
        let mut found: Vec<(f64, Vec<i32>)> = std::thread::scope(|sc| {
            let hs: Vec<_> = (0..threads as u64)
                .map(|t| sc.spawn(move || anneal(base, free, n, list, touch, 1000 + t, budget)))
                .collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (cost, s) = &found[0];
        let count = |len: usize| {
            list.iter()
                .filter(|w| w.terms.iter().map(|t| t.1.unsigned_abs() as usize).sum::<usize>() == 2 * len)
                .filter(|w| w.terms.iter().map(|&(e, k)| s[e] * k).sum::<i32>().rem_euclid(base.z) == 0)
                .count()
        };
        println!(
            "// {}: z={} cost={:.1} (worst {:.1}) 4-cycles={} 6-cycles={}",
            base.name,
            base.z,
            cost,
            found.last().unwrap().0,
            count(2),
            count(3)
        );
        println!("// parity shift {}", s[free]);
        let mut i = 0;
        for cols in base.rows {
            let row: Vec<String> = cols
                .iter()
                .map(|c| {
                    let v = format!("({c}, {})", s[i]);
                    i += 1;
                    v
                })
                .collect();
            println!("    &[{}],", row.join(", "));
        }
    }
}
