// SPDX-License-Identifier: AGPL-3.0-or-later
//! Damped modes, eight at a time: each a point going round a circle that shrinks. `v` is where a force goes in (a
//! velocity), `w` what is heard (a displacement times its angular frequency), so a sound begins at 0 however it starts.

use crate::math::madd;

pub const LANES: usize = 8;
pub type Lane = [f32; LANES];
/// What a run of modes adds up to, in four parts so that eight lanes fold in one step.
pub type Sum = [f32; 4];

#[derive(Clone, Copy, Default)]
#[repr(C, align(16))]
pub struct State {
    pub v: Lane,
    pub w: Lane,
}

/// A step round the circle: the radius times the cosine and the sine of the angle a sample.
#[derive(Clone, Copy, Default)]
#[repr(C, align(16))]
pub struct Turn {
    pub c: Lane,
    pub s: Lane,
}

impl Turn {
    /// The same turn with its radius scaled lane by lane.
    #[inline(always)]
    pub fn scaled(&self, by: &Lane) -> Turn {
        let mut t = *self;
        for i in 0..LANES {
            t.c[i] *= by[i];
            t.s[i] *= by[i];
        }
        t
    }
    /// This turn and then `next`, as one.
    #[inline(always)]
    pub fn then(&self, next: &Turn) -> Turn {
        let mut t = Turn::default();
        for i in 0..LANES {
            t.c[i] = madd(-self.s[i], next.s[i], self.c[i] * next.c[i]);
            t.s[i] = madd(self.s[i], next.c[i], self.c[i] * next.s[i]);
        }
        t
    }
    /// The turn that undoes this one; none for a lane that has none.
    pub fn back(&self) -> Turn {
        let mut t = Turn::default();
        for i in 0..LANES {
            let size = self.c[i] * self.c[i] + self.s[i] * self.s[i];
            if size > 0.0 {
                (t.c[i], t.s[i]) = (self.c[i] / size, -self.s[i] / size);
            }
        }
        t
    }
}

/// The samples [`State::ring`] hears from one state.
const STRIDE: usize = 4;

impl State {
    #[inline(always)]
    pub fn step(&mut self, t: &Turn) {
        let State { v, w } = *self;
        for i in 0..LANES {
            self.v[i] = madd(-t.s[i], w[i], t.c[i] * v[i]);
        }
        for i in 0..LANES {
            self.w[i] = madd(t.s[i], v[i], t.c[i] * w[i]);
        }
    }
    /// Adds what is heard.
    #[inline(always)]
    fn sound(&self, out: &mut Sum) {
        for i in 0..4 {
            out[i] += self.w[i] + self.w[i + 4];
        }
    }
    /// Adds what is heard a turn from now.
    #[inline(always)]
    fn hear(&self, t: &Turn, out: &mut Sum) {
        for i in 0..4 {
            out[i] = madd(self.w[i], t.c[i], out[i]);
        }
        for i in 0..4 {
            out[i] = madd(self.v[i], t.s[i], out[i]);
        }
        for i in 0..4 {
            out[i] = madd(self.w[i + 4], t.c[i + 4], out[i]);
        }
        for i in 0..4 {
            out[i] = madd(self.v[i + 4], t.s[i + 4], out[i]);
        }
    }
    /// Rings on by itself for `out.len()` samples. Nothing pushes it, so the state only has to move every [`STRIDE`]
    /// samples: each of those is heard straight from it, at half the arithmetic of a step. Compiled by itself:
    /// inlined, it was not made into whole vectors everywhere.
    #[inline(never)]
    pub fn ring(&mut self, turn: &Turn, out: &mut [Sum]) {
        let two = turn.then(turn);
        let turns = [*turn, two, two.then(turn), two.then(&two)];
        let mut s = *self;
        let (strides, rest) = out.as_chunks_mut::<STRIDE>();
        for out in strides {
            for k in 0..STRIDE {
                s.hear(&turns[k], &mut out[k]);
            }
            s.step(&turns[STRIDE - 1]);
        }
        for out in rest {
            s.step(turn);
            s.sound(out);
        }
        *self = s;
    }
    /// Rings on while `drive` pushes each mode by its `push`. By itself as [`State::ring`] is.
    #[inline(never)]
    pub fn answer(&mut self, turn: &Turn, damping: f32, push: &Lane, drive: &[f32], out: &mut [Sum]) {
        let turn = turn.scaled(&[damping; LANES]);
        let mut s = *self;
        for (out, &x) in out.iter_mut().zip(drive) {
            s.step(&turn);
            for i in 0..LANES {
                s.v[i] = madd(push[i], x, s.v[i]);
            }
            s.sound(out);
        }
        *self = s;
    }
    pub fn scale(&mut self, by: f32) {
        for i in 0..LANES {
            self.v[i] *= by;
        }
        for i in 0..LANES {
            self.w[i] *= by;
        }
    }
    /// The furthest any mode is from rest.
    #[inline]
    pub fn peak(&self) -> f32 {
        largest(&self.v).max(largest(&self.w))
    }
}

/// The largest magnitude. Without their sign floats are in the order of their bits, and whole numbers' maximum is one
/// the compiler takes a vector at a time.
#[inline]
pub fn largest(x: &[f32]) -> f32 {
    f32::from_bits(x.iter().fold(0, |most, x| most.max(x.to_bits() & 0x7fff_ffff)))
}

#[inline(always)]
pub fn fold(s: &Sum) -> f32 {
    (s[0] + s[1]) + (s[2] + s[3])
}

/// [`fold`] for a run, into the first `from.len()` of `to`.
#[inline]
pub fn folds(from: &[Sum], to: &mut [f32]) {
    let (fours, rest) = from.as_chunks::<4>();
    let (to_fours, to_rest) = to[..from.len()].as_chunks_mut::<4>();
    for (to, s) in to_fours.iter_mut().zip(fours) {
        *to = fold_four(s);
    }
    for (to, s) in to_rest.iter_mut().zip(rest) {
        *to = fold(s);
    }
}

/// Written out: from the plain form the compiler makes several times the instructions.
#[cfg(target_arch = "aarch64")]
#[inline(always)]
fn fold_four(s: &[Sum; 4]) -> [f32; 4] {
    use core::arch::aarch64::{vld1q_f32, vpaddq_f32, vst1q_f32};
    let mut to = [0.0; 4];
    // SAFETY: every aarch64 this is built for has NEON, and each pointer is to four floats.
    unsafe {
        let [a, b, c, d] = [vld1q_f32(s[0].as_ptr()), vld1q_f32(s[1].as_ptr()), vld1q_f32(s[2].as_ptr()), vld1q_f32(s[3].as_ptr())];
        vst1q_f32(to.as_mut_ptr(), vpaddq_f32(vpaddq_f32(a, b), vpaddq_f32(c, d)));
    }
    to
}
#[cfg(not(target_arch = "aarch64"))]
#[inline(always)]
fn fold_four(s: &[Sum; 4]) -> [f32; 4] {
    [fold(&s[0]), fold(&s[1]), fold(&s[2]), fold(&s[3])]
}

/// The turn by `angle * ratio` for a ratio near 1, from the turn by `angle`: a small turn more, by series.
#[inline(always)]
pub fn retune(c: f32, s: f32, angle: f32, ratio: f32) -> (f32, f32) {
    let d = angle * (ratio - 1.0);
    let (dc, ds) = (1.0 - 0.5 * d * d, d * (1.0 - d * d / 6.0));
    (c * dc - s * ds, s * dc + c * ds)
}
