// SPDX-License-Identifier: AGPL-3.0-or-later
//! The modeled note: a felt hammer thrown at a stiff string.
//!
//! The string is a sum of damped modes, the hammer a mass behind a nonlinear spring that is stiffer the more it is
//! pressed and gives back less than it took (Stulov 1995). A faster hammer presses harder, so leaves sooner and
//! excites higher partials: velocity changes the tone with no layers and no filter. While they touch, each sample's
//! force is solved together with the motion it causes, so the pair stays stable however stiff the felt is.

use crate::math::{cos, exp, madd, powf, sin, sqrt, sqrtf};
use crate::model::{Model, PARTIALS};
use crate::modes::{fold, retune, Lane, State, Sum, Turn, LANES};
use crate::source::{Source, Strike};
use crate::{CHUNK, FIRST_KEY, KEYS};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::f64::consts::{LN_10, PI, TAU};

/// The lowest partials have two modes: the unison's strings moving together, heard first and soon spent, and against
/// each other, which the bridge hardly takes energy from.
const DOUBLED: usize = 16;
const GROUPS: usize = (PARTIALS + DOUBLED) / LANES;
/// The share of the blow in the first, and both decays against the model's.
const TOGETHER: f32 = 0.78;
const TOGETHER_LOSS: f32 = 2.2;
const APART_LOSS: f32 = 0.55;
/// A group of modes no further from rest than this (-114 dB) is at rest.
const REST: f32 = 2.0e-6;
/// The felt's memory of having been pressed, seconds.
const FELT_MEMORY: f64 = 5.0e-4;
/// The hammer is done with when it has fallen this far, meters, or after this long, seconds.
const HAMMER_GONE: f32 = -5.0e-4;
const HAMMER_TIME: f32 = 0.03;
/// Newtons at the bridge to full scale.
const OUTPUT: f64 = 1.0 / 140.0;

#[derive(Clone, Copy, Default)]
struct Partial {
    /// Radians a sample, with cosine and sine.
    angle: f32,
    c: f32,
    s: f32,
    /// What a sample takes off the amplitude.
    loss: f32,
    /// What the listener gets for the string's motion.
    out: f32,
    /// How much of the hammer's width the partial sees.
    width: f32,
}

#[derive(Clone, Copy)]
struct KeyTable {
    partials: [Partial; PARTIALS],
    len: usize,
    /// Velocity a newton gives a mode in a sample.
    push: f32,
    strike_point: f32,
    /// Half the detuning, as a ratio less 1.
    detune: f32,
    stiffness: f32,
    exponent: f32,
    mass: f32,
}

/// Every key's strings and hammer at one sample rate.
pub struct StringTables {
    keys: Box<[KeyTable]>,
    loss: f32,
    memory: f32,
    dt: f32,
}

/// The frequency of a key's partial `n`, in tune at the first.
pub(crate) fn partial_hz(model: &Model, key: usize, n: usize) -> f64 {
    let midi = f32::from(FIRST_KEY) + key as f32;
    let b = model.strings.inharmonicity.linear(midi);
    let f0 = 440.0 * exp((f64::from(midi) - 69.0) / 12.0 * core::f64::consts::LN_2);
    let n = n as f64;
    f0 * n * sqrt((1.0 + b * n * n) / (1.0 + b))
}

/// The loss per second of a partial of a key, as an exponent.
pub(crate) fn partial_loss(model: &Model, key: usize, hz: f64) -> f64 {
    let decay = model.strings.decay.ratio(f32::from(FIRST_KEY) + key as f32);
    3.0 * LN_10 * (1.0 / decay + f64::from(model.strings.high_loss) * hz * hz * 1.0e-6)
}

/// How well the board gives a frequency to the air: little below its size, and falling again at the top.
pub(crate) fn radiation(hz: f64) -> f64 {
    let low = (hz / 65.0) * (hz / 65.0);
    low / (1.0 + low) / sqrt(1.0 + (hz / 4500.0) * (hz / 4500.0))
}

impl StringTables {
    pub(crate) const HEAP: usize = KEYS * size_of::<KeyTable>();

    pub(crate) fn new(model: &Model, rate: f64) -> StringTables {
        let dt = 1.0 / rate;
        let top = (0.42 * rate).min(12_000.0);
        let keys: Vec<KeyTable> = (0..KEYS)
            .map(|key| {
                let midi = f32::from(FIRST_KEY) + key as f32;
                let mass = model.strings.mass.ratio(midi);
                let impedance = 2.0 * partial_hz(model, key, 1) * mass;
                let level = exp(model.level.linear(midi) * LN_10 / 20.0) * OUTPUT * impedance;
                let mut partials = [Partial::default(); PARTIALS];
                let mut len = 0;
                for (i, p) in partials.iter_mut().enumerate().take(model.strings.partials) {
                    let hz = partial_hz(model, key, i + 1);
                    if hz > top {
                        break;
                    }
                    let angle = TAU * hz * dt;
                    // The bridge end of odd and even partials pulls opposite ways.
                    let sign = if i % 2 == 0 { 1.0 } else { -1.0 };
                    let across = 0.012 * (i + 1) as f64;
                    *p = Partial {
                        angle: angle as f32,
                        c: cos(angle) as f32,
                        s: sin(angle) as f32,
                        loss: (partial_loss(model, key, hz) * dt) as f32,
                        out: (sign * level * radiation(hz)) as f32,
                        width: (1.0 / (1.0 + across * across)) as f32,
                    };
                    len = i + 1;
                }
                KeyTable {
                    partials,
                    len,
                    push: (2.0 * dt / mass) as f32,
                    strike_point: model.hammer.strike_point.linear(midi) as f32,
                    detune: (model.strings.detune.linear(midi) / 2400.0 * core::f64::consts::LN_2) as f32,
                    stiffness: model.hammer.stiffness.ratio(midi) as f32,
                    exponent: model.hammer.exponent.linear(midi) as f32,
                    mass: model.hammer.mass.ratio(midi) as f32,
                }
            })
            .collect();
        StringTables { keys: keys.into_boxed_slice(), loss: model.hammer.loss, memory: (1.0 - exp(-dt / FELT_MEMORY)) as f32, dt: dt as f32 }
    }
}

/// The hammer in flight, and what the felt needs to know.
#[derive(Clone, Copy, Default)]
struct Felt {
    active: bool,
    /// Meters past the string's rest, and m/s.
    position: f32,
    speed: f32,
    /// The compression the felt remembers, raised to the exponent.
    pressed: f32,
    stiffness: f32,
    exponent: f32,
    loss: f32,
    memory: f32,
    dt: f32,
    /// The hammer's motion for a newton in one sample, and the hammer's and string's coming together.
    recoil: f32,
    give: f32,
    left: f32,
}

impl Felt {
    /// The force when the felt would be pressed by `x` meters if it did not push back.
    #[inline]
    fn force(&mut self, x: f32) -> f32 {
        if x <= 0.0 {
            self.pressed -= self.pressed * self.memory;
            return 0.0;
        }
        // Newton's method from above on a rising convex curve: every step stays above the root, so the force found is
        // never more than the felt's.
        let lost = self.loss * self.pressed;
        let stiff = self.give * self.stiffness;
        let mut at = x;
        for _ in 0..4 {
            let slope = powf(at, self.exponent - 1.0);
            let push = slope * at - lost;
            if push <= 0.0 {
                break;
            }
            let step = (at - x + stiff * push) / (1.0 + stiff * self.exponent * slope);
            at = (at - step).max(0.0);
            if step < 1.0e-4 * at {
                break;
            }
        }
        self.pressed += (powf(at, self.exponent) - self.pressed) * self.memory;
        ((x - at) / self.give).max(0.0)
    }
}

#[derive(Clone, Copy)]
struct Voice {
    state: [State; GROUPS],
    turn: [Turn; GROUPS],
    /// The string's displacement at the hammer for each mode, and what a newton does to `v` and `w`.
    reach: [Lane; GROUPS],
    push_v: [Lane; GROUPS],
    push_w: [Lane; GROUPS],
    /// The groups that sound, a bit each.
    live: u16,
    felt: Felt,
}

const REST_VOICE: Voice = Voice {
    state: [State { v: [0.0; LANES], w: [0.0; LANES] }; GROUPS],
    turn: [Turn { c: [0.0; LANES], s: [0.0; LANES] }; GROUPS],
    reach: [[0.0; LANES]; GROUPS],
    push_v: [[0.0; LANES]; GROUPS],
    push_w: [[0.0; LANES]; GROUPS],
    live: 0,
    felt: Felt {
        active: false,
        position: 0.0,
        speed: 0.0,
        pressed: 0.0,
        stiffness: 0.0,
        exponent: 1.0,
        loss: 0.0,
        memory: 0.0,
        dt: 0.0,
        recoil: 0.0,
        give: 1.0,
        left: 0.0,
    },
};

/// Hammer and strings, computed.
pub struct Modeled {
    voices: Box<[Voice]>,
}

/// Which group and lane holds a partial's mode: the doubled partials' two sets alternate by group, low ones first.
#[inline]
fn place(partial: usize, second: bool) -> (usize, usize) {
    let (group, lane) = (partial / LANES, partial % LANES);
    if partial < DOUBLED {
        (group * 2 + usize::from(second), lane)
    } else {
        (group + DOUBLED / LANES, lane)
    }
}

impl Modeled {
    pub(crate) const HEAP: usize = KEYS * size_of::<Voice>();
}

impl Voice {
    fn strike(&mut self, table: &KeyTable, tables: &StringTables, strike: &Strike) {
        let together = TOGETHER - 0.35 * strike.soft;
        let point = (table.strike_point * strike.strike_point).clamp(0.01, 0.5);
        // sin(n * pi * point) by recurrence.
        let turn = 2.0 * crate::math::cosf(PI as f32 * point);
        let (mut before, mut now) = (0.0, crate::math::sinf(PI as f32 * point));
        let mut give = 0.0;
        self.live = 0;
        for (n, p) in table.partials[..table.len].iter().enumerate() {
            let shape = now * p.width;
            (before, now) = (now, turn * now - before);
            let doubled = n < DOUBLED;
            for second in [false, true] {
                if second && !doubled {
                    break;
                }
                let (share, loss, side) = match (doubled, second) {
                    (false, _) => (1.0, 1.0, 0.0),
                    (_, false) => (together, TOGETHER_LOSS, 1.0),
                    (_, true) => (1.0 - together, APART_LOSS, -1.0),
                };
                let (g, i) = place(n, second);
                let (c, s) = retune(p.c, p.s, p.angle, strike.tune * (1.0 + side * table.detune * strike.detune));
                let x = p.loss * loss / strike.decay;
                let radius = 1.0 - x + 0.5 * x * x;
                self.turn[g].c[i] = c * radius;
                self.turn[g].s[i] = s * radius;
                // The blow lands in the middle of the sample: half a turn of it is already displacement.
                let half_c = sqrtf(0.5 * (1.0 + c));
                let half_s = 0.5 * s / half_c;
                let push = table.push * shape * share;
                // The state is in the listener's units: the string's times `out`.
                let reach = shape / (p.angle * p.out) * tables.dt;
                self.reach[g][i] = reach;
                self.push_v[g][i] = push * half_c * p.out;
                self.push_w[g][i] = push * half_s * p.out;
                give += reach * self.push_w[g][i];
                self.live |= 1 << g;
            }
        }
        let recoil = tables.dt / table.mass;
        let at: f32 = (0..GROUPS).map(|g| (0..LANES).map(|i| self.reach[g][i] * self.state[g].w[i]).sum::<f32>()).sum();
        self.felt = Felt {
            active: true,
            position: at,
            speed: strike.speed,
            pressed: 0.0,
            stiffness: table.stiffness * strike.hardness,
            exponent: table.exponent,
            loss: tables.loss,
            memory: tables.memory,
            dt: tables.dt,
            recoil,
            give: give + 0.5 * tables.dt * recoil,
            left: HAMMER_TIME,
        };
    }

    /// A run with the hammer at the string: all the modes sample by sample, since the force needs them all.
    fn touched(&mut self, damping: f32, out: &mut [Sum], knock: &mut [f32]) {
        let felt = &mut self.felt;
        let mut turn = self.turn;
        for t in &mut turn {
            *t = t.scaled(&[damping; LANES]);
        }
        // Set bits only: a short string has few groups.
        let mut groups = [0; GROUPS];
        let mut len = 0;
        for g in (0..GROUPS).filter(|g| self.live & 1 << g != 0) {
            groups[len] = g;
            len += 1;
        }
        for (out, knock) in out.iter_mut().zip(knock) {
            let mut at = [0.0; LANES];
            for &g in &groups[..len] {
                self.state[g].step(&turn[g]);
                for i in 0..LANES {
                    at[i] = madd(self.reach[g][i], self.state[g].w[i], at[i]);
                }
            }
            let at = (at[0] + at[4]) + (at[1] + at[5]) + (at[2] + at[6]) + (at[3] + at[7]);
            let position = felt.position + felt.speed * felt.dt;
            let force = felt.force(position - at);
            felt.speed -= force * felt.recoil;
            felt.position = position - 0.5 * force * felt.recoil * felt.dt;
            *knock += force;
            for &g in &groups[..len] {
                let s = &mut self.state[g];
                for i in 0..LANES {
                    s.v[i] = madd(self.push_v[g][i], force, s.v[i]);
                    s.w[i] = madd(self.push_w[g][i], force, s.w[i]);
                }
                for i in 0..4 {
                    out[i] += s.w[i] + s.w[i + 4];
                }
            }
        }
        felt.left -= out.len() as f32 * felt.dt;
        felt.active = felt.left > 0.0 && (felt.speed > 0.0 || felt.position > HAMMER_GONE);
    }
}

impl Modeled {
    pub(crate) fn render_key(&mut self, key: usize, damping: f32, out: &mut [f32], knock: &mut [f32]) -> bool {
        let voice = &mut self.voices[key];
        let mut sum = [[0.0; 4]; CHUNK];
        let sum = &mut sum[..out.len()];
        if voice.felt.active {
            voice.touched(damping, sum, knock);
        } else {
            for g in 0..GROUPS {
                if voice.live & 1 << g == 0 {
                    continue;
                }
                let state = &mut voice.state[g];
                state.ring(&voice.turn[g], damping, sum);
                if state.peak() < REST {
                    *state = State::default();
                    voice.live &= !(1 << g);
                }
            }
        }
        for (out, s) in out.iter_mut().zip(sum.iter()) {
            *out += fold(s);
        }
        voice.felt.active || voice.live != 0
    }
}

impl Source for Modeled {
    type Tables = StringTables;

    fn new() -> Modeled {
        Modeled { voices: alloc::vec![REST_VOICE; KEYS].into_boxed_slice() }
    }

    fn strike(&mut self, _slot: usize, key: usize, tables: &StringTables, strike: &Strike) {
        self.voices[key].strike(&tables.keys[key], tables, strike);
    }

    fn render(&mut self, _slot: usize, key: usize, _tables: &StringTables, damping: f32, out: &mut [f32], knock: &mut [f32]) -> bool {
        self.render_key(key, damping, out, knock)
    }

    fn scale(&mut self, slot: usize, gain: f32) {
        let Some(voice) = self.voices.get_mut(slot) else { return };
        for s in &mut voice.state {
            for x in s.v.iter_mut().chain(&mut s.w) {
                *x *= gain;
            }
        }
        if gain == 0.0 {
            voice.live = 0;
            voice.felt.active = false;
        }
    }

    fn reset(&mut self) {
        for key in 0..KEYS {
            self.scale(key, 0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 48_000.0;

    fn blow(speed: f32, hardness: f32, strike_point: f32) -> Strike {
        Strike { speed, hardness, strike_point, detune: 1.0, decay: 1.0, tune: 1.0, soft: 0.0, touch: 0.5 }
    }

    /// The energy a voice's modes hold, in joules, from the listener's units back to the string's.
    fn string_energy(voice: &Voice, table: &KeyTable) -> f64 {
        let modal_mass = 2.0 / f64::from(table.push) / RATE / 2.0;
        let mut energy = 0.0;
        for (n, p) in table.partials[..table.len].iter().enumerate() {
            let (mut v, mut w) = (0.0, 0.0);
            for second in [false, true] {
                if second && n >= DOUBLED {
                    break;
                }
                let (g, i) = place(n, second);
                v += f64::from(voice.state[g].v[i] / p.out);
                w += f64::from(voice.state[g].w[i] / p.out);
            }
            energy += modal_mass * (v * v + w * w) / 2.0;
        }
        energy
    }

    #[test]
    fn a_blow_pushes_only_ends_and_gives_the_string_no_more_than_the_hammer_had() {
        let tables = StringTables::new(&Model::oscairn(), RATE);
        for key in 0..KEYS {
            for (speed, hardness) in [(0.2, 1.0), (1.5, 1.0), (6.0, 1.0), (6.0, 16.0)] {
                let mut source = Modeled::new();
                source.strike(key, key, &tables, &blow(speed, hardness, 1.0));
                let had = 0.5 * f64::from(tables.keys[key].mass) * f64::from(speed) * f64::from(speed);
                let mut most = 0.0f64;
                let mut pushed = 0.0;
                while source.voices[key].felt.active {
                    let (mut out, mut knock) = ([0.0; 16], [0.0; 16]);
                    source.render(key, key, &tables, 1.0, &mut out, &mut knock);
                    assert!(knock.iter().all(|f| *f >= 0.0 && f.is_finite()), "key {key}");
                    pushed += knock.iter().sum::<f32>();
                    most = most.max(string_energy(&source.voices[key], &tables.keys[key]));
                }
                assert!(pushed > 0.0, "key {key} was not struck");
                assert!(most <= had * 1.001, "key {key} at {speed} m/s, hardness {hardness}: {most} J of {had} J");
            }
        }
    }

    #[test]
    fn a_partial_with_a_node_where_the_hammer_strikes_stays_silent() {
        let model = Model::oscairn();
        let tables = StringTables::new(&model, RATE);
        let key = 24;
        let mut source = Modeled::new();
        // Strike at an eighth of the length: partials 8, 16, ... rest there.
        source.strike(key, key, &tables, &blow(2.0, 1.0, 0.125 / tables.keys[key].strike_point));
        while source.voices[key].felt.active {
            source.render(key, key, &tables, 1.0, &mut [0.0; 64], &mut [0.0; 64]);
        }
        let size = |n: usize| {
            let (g, i) = place(n - 1, false);
            let s = &source.voices[key].state[g];
            (s.v[i].hypot(s.w[i]) / tables.keys[key].partials[n - 1].out).abs()
        };
        for n in [8, 16, 24] {
            assert!(size(n) < 1.0e-3 * size(1), "partial {n}: {} against {}", size(n), size(1));
        }
        assert!(size(7) > 1.0e-2 * size(1));
    }

    #[test]
    fn every_mode_has_its_own_place() {
        let mut seen = [[false; LANES]; GROUPS];
        for n in 0..PARTIALS {
            for second in [false, true] {
                if second && n >= DOUBLED {
                    break;
                }
                let (g, i) = place(n, second);
                assert!(!core::mem::replace(&mut seen[g][i], true));
            }
        }
        assert!(seen.iter().flatten().all(|&x| x));
    }
}
