// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the built-in piano costs by the number of keys sounding, pedal down, in blocks of 128 frames at 48 kHz:
//! microseconds a block on this machine, and the rest and per-voice cost fitted to them (docs/performance.md).
//!
//! `voices <case> <0 or 1>` runs one case once, without or with its blocks measured, for an instruction counter.
//! `voices render <file>` writes a fixed 12 s performance as raw 32-bit float stereo, to compare two builds by.
use oscairn_piano_core::{prepare, Engine, Model, Params};
use std::time::Instant;

const BLOCK: usize = 128;
/// The built-in model's first key of 88.
const A0: usize = 9;

struct Case {
    name: &'static str,
    /// Keys struck at once (spread over the keyboard), blocks played before measuring, and blocks measured.
    keys: usize,
    before: usize,
    blocks: usize,
}

const CASES: [Case; 6] = [
    Case { name: "0 keys, pedal down", keys: 0, before: 40, blocks: 40 },
    Case { name: "16 keys 0.3 s after, pedal down", keys: 16, before: 110, blocks: 40 },
    Case { name: "48 keys 0.3 s after, pedal down", keys: 48, before: 110, blocks: 40 },
    Case { name: "64 keys 0.3 s after, pedal down", keys: 64, before: 110, blocks: 40 },
    Case { name: "88 keys 0.3 s after, pedal down", keys: 88, before: 110, blocks: 40 },
    Case { name: "88 keys struck at once, pedal down, first 2 blocks", keys: 88, before: 0, blocks: 2 },
];

fn play(e: &mut Engine, p: &Params, blocks: usize) {
    let (mut l, mut r) = ([0.0; BLOCK], [0.0; BLOCK]);
    for _ in 0..blocks {
        e.render(p, &mut l, &mut r, |_, _| {});
        std::hint::black_box((&l, &r));
    }
}

fn spread(keys: usize) -> impl Iterator<Item = usize> {
    (0..keys).map(move |n| A0 + n * 88 / keys.max(1))
}

/// Microseconds a block.
fn run(e: &mut Engine, p: &Params, case: &Case, measure: bool) -> f64 {
    e.reset();
    e.set_sustain(1.0, p);
    play(e, p, 20);
    let burst = case.before == 0;
    if !burst {
        spread(case.keys).for_each(|k| _ = e.strike(k, 0.8, p));
        play(e, p, case.before);
    }
    let start = Instant::now();
    if measure {
        if burst {
            spread(case.keys).for_each(|k| _ = e.strike(k, 0.8, p));
        }
        play(e, p, case.blocks);
    }
    start.elapsed().as_secs_f64() * 1.0e6 / case.blocks as f64
}

/// Pedal chords, a burst of every key, and a phrase under the pedal left to ring: 12 s, nearly all of it pedal down.
fn render(path: &str) {
    let p = Params::default();
    let mut e = Engine::new(prepare(&Model::oscairn(), 48_000.0));
    let mut out = Vec::new();
    let mut blocks = |e: &mut Engine, n: usize| {
        let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
        for _ in 0..n {
            e.render(&p, &mut l, &mut r, |_, _| {});
            for (l, r) in l.iter().zip(&r) {
                out.extend_from_slice(&l.to_le_bytes());
                out.extend_from_slice(&r.to_le_bytes());
            }
        }
    };
    e.set_sustain(1.0, &p);
    for (i, chord) in [[3, 15, 22, 27], [8, 20, 27, 32], [10, 22, 29, 34], [15, 27, 34, 39]].iter().enumerate() {
        for &k in chord {
            e.strike(A0 + k + 12, 0.3 + 0.15 * i as f32, &p);
        }
        blocks(&mut e, 250);
    }
    e.set_sustain(0.0, &p);
    blocks(&mut e, 40);
    e.set_sustain(1.0, &p);
    (A0..A0 + 88).for_each(|k| _ = e.strike(k, 0.9, &p));
    blocks(&mut e, 1800);
    e.release_all(&p);
    e.set_sustain(0.0, &p);
    blocks(&mut e, 60);
    e.set_sustain(1.0, &p);
    for (i, k) in [39, 43, 46, 51, 46, 43, 39, 27].iter().enumerate() {
        e.strike(A0 + k, 0.2 + 0.1 * i as f32, &p);
        blocks(&mut e, 30);
        e.release(A0 + k, &p);
    }
    blocks(&mut e, 1360);
    std::fs::write(path, out).expect("cannot write the file");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [what, path] = &args[..] {
        if what == "render" {
            return render(path);
        }
    }
    let (p, model) = (Params::default(), Model::oscairn());
    let mut e = Engine::new(prepare(&model, 48_000.0));
    let numbers: Vec<usize> = args.iter().filter_map(|a| a.parse().ok()).collect();
    if let [case, measure] = numbers[..] {
        run(&mut e, &p, &CASES[case], measure != 0);
        println!("{} blocks of {}", CASES[case].blocks * measure.min(1), CASES[case].name);
        return;
    }
    let mut sustained = Vec::new();
    for case in &CASES {
        let best = (0..15).map(|_| run(&mut e, &p, case, true)).fold(f64::MAX, f64::min);
        println!("{best:8.1} us  {}", case.name);
        if case.before > 0 && case.keys > 0 {
            sustained.push((case.keys as f64, best));
        }
    }
    // Least squares over the sustained cases: the cost of the instrument around its notes, and of each note.
    let n = sustained.len() as f64;
    let (sx, sy) = sustained.iter().fold((0.0, 0.0), |(a, b), (x, y)| (a + x, b + y));
    let (sxx, sxy) = sustained.iter().fold((0.0, 0.0), |(a, b), (x, y)| (a + x * x, b + x * y));
    let per = (n * sxy - sx * sy) / (n * sxx - sx * sx);
    println!("{:8.1} us  rest, and {per:.2} us a key", (sy - per * sx) / n);
}
