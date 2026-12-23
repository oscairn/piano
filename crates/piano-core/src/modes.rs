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
}

impl State {
    #[inline(always)]
    pub fn step(&mut self, t: &Turn) {
        for i in 0..LANES {
            let (v, w) = (self.v[i], self.w[i]);
            self.v[i] = madd(-t.s[i], w, t.c[i] * v);
            self.w[i] = madd(t.s[i], v, t.c[i] * w);
        }
    }
    /// Rings on by itself for `out.len()` samples.
    #[inline]
    pub fn ring(&mut self, turn: &Turn, damping: f32, out: &mut [Sum]) {
        let turn = turn.scaled(&[damping; LANES]);
        let mut s = *self;
        for out in out {
            s.step(&turn);
            for i in 0..4 {
                out[i] += s.w[i] + s.w[i + 4];
            }
        }
        *self = s;
    }
    /// Rings on while `drive` pushes each mode by its `push`.
    #[inline]
    pub fn answer(&mut self, turn: &Turn, damping: f32, push: &Lane, drive: &[f32], out: &mut [Sum]) {
        let turn = turn.scaled(&[damping; LANES]);
        let mut s = *self;
        for (out, &x) in out.iter_mut().zip(drive) {
            s.step(&turn);
            for i in 0..LANES {
                s.v[i] = madd(push[i], x, s.v[i]);
            }
            for i in 0..4 {
                out[i] += s.w[i] + s.w[i + 4];
            }
        }
        *self = s;
    }
    /// The furthest any mode is from rest.
    #[inline]
    pub fn peak(&self) -> f32 {
        self.v.iter().chain(&self.w).fold(0.0, |m, x| m.max(x.abs()))
    }
}

#[inline(always)]
pub fn fold(s: &Sum) -> f32 {
    (s[0] + s[1]) + (s[2] + s[3])
}

/// The turn by `angle * ratio` for a ratio near 1, from the turn by `angle`: a small turn more, by series.
#[inline(always)]
pub fn retune(c: f32, s: f32, angle: f32, ratio: f32) -> (f32, f32) {
    let d = angle * (ratio - 1.0);
    let (dc, ds) = (1.0 - 0.5 * d * d, d * (1.0 - d * d / 6.0));
    (c * dc - s * ds, s * dc + c * ds)
}
