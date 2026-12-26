// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the built-in piano costs in blocks of 128 frames, in the cases that matter: microseconds a block on this
//! machine. `cost <case> <0 or 1>` runs one case once, without or with the blocks measured, for an instruction
//! counter: the difference between the two is theirs (docs/performance.md).
use oscairn_piano_core::{prepare, Engine, Model, Params};
use std::time::Instant;

struct Case {
    name: &'static str,
    /// Notes a semitone apart to begin with, and the blocks they play before measuring.
    sounding: usize,
    before: usize,
    /// Notes a fourth and more apart struck as the measuring begins, and its blocks.
    struck: usize,
    blocks: usize,
    pedal: f32,
}

const CASES: [Case; 5] = [
    Case { name: "10 notes struck, pedal up", sounding: 0, before: 0, struck: 10, blocks: 2, pedal: 0.0 },
    Case { name: "10 notes struck, pedal down", sounding: 0, before: 0, struck: 10, blocks: 2, pedal: 1.0 },
    Case { name: "64 notes 0.1 s after, pedal down", sounding: 64, before: 40, struck: 0, blocks: 20, pedal: 1.0 },
    Case { name: "64 notes 2 s after, pedal down", sounding: 64, before: 750, struck: 0, blocks: 20, pedal: 1.0 },
    Case { name: "64 notes sounding, 10 struck again, pedal down", sounding: 64, before: 40, struck: 10, blocks: 2, pedal: 1.0 },
];

fn play(e: &mut Engine, p: &Params, blocks: usize) {
    let (mut l, mut r) = ([0.0; 128], [0.0; 128]);
    for _ in 0..blocks {
        e.render(p, &mut l, &mut r, |_, _| {});
        std::hint::black_box((&l, &r));
    }
}

/// Microseconds a block.
fn run(e: &mut Engine, p: &Params, case: &Case, measure: bool) -> f64 {
    e.reset();
    e.set_sustain(case.pedal, p);
    play(e, p, 20);
    for n in 0..case.sounding {
        e.strike(21 + n, 0.8, p);
    }
    play(e, p, case.before);
    let start = Instant::now();
    if measure {
        for n in 0..case.struck {
            e.strike(21 + 7 * n, 0.9, p);
        }
        play(e, p, case.blocks);
    }
    start.elapsed().as_secs_f64() * 1.0e6 / case.blocks as f64
}

fn main() {
    let args: Vec<usize> = std::env::args().skip(1).filter_map(|a| a.parse().ok()).collect();
    let (p, model) = (Params::default(), Model::oscairn());
    let start = Instant::now();
    let mut e = Engine::new(prepare(&model, 48_000.0));
    let prepared = start.elapsed().as_secs_f64() * 1.0e6;
    if let [case, measure] = args[..] {
        run(&mut e, &p, &CASES[case], measure != 0);
        println!("{} blocks of {}", CASES[case].blocks * measure.min(1), CASES[case].name);
        return;
    }
    println!("{prepared:8.1} us  preparing the model");
    for case in &CASES {
        let best = (0..20).map(|_| run(&mut e, &p, case, true)).fold(f64::MAX, f64::min);
        println!("{best:8.1} us  {}", case.name);
    }
}
