// SPDX-License-Identifier: AGPL-3.0-or-later
//! Stereo soundstage: player-perspective key placement, inter-channel arrival delay (ITD), and
//! subtle side-channel early-reflection decorrelation.

use crate::math::sqrtf;
use crate::FIRST_KEY;
use core::f32::consts::TAU;

/// Maximum key-to-key stereo pan at A0 / C8 (~12 dB L/R separation with constant power).
pub(crate) const MAX_PLACE: f32 = 0.60;
/// Maximum inter-channel arrival delay across the keyboard (450 us, ~15 cm path difference).
const ITD_SEC: f32 = 0.000_45;
const ITD_LEN: usize = 128;
const ITD_MASK: usize = ITD_LEN - 1;

/// Two short coprime Schroeder allpass diffusers (1.73 ms, 3.17 ms) for subtle side-channel bloom.
const AP1_SEC: f32 = 0.001_73;
const AP1_LEN: usize = 512;
const AP1_MASK: usize = AP1_LEN - 1;
const AP2_SEC: f32 = 0.003_17;
const AP2_LEN: usize = 1024;
const AP2_MASK: usize = AP2_LEN - 1;
const AP_G: f32 = 0.5;
/// High-pass cutoff (Hz) on the decorrelator input so low bass stays centered and phase-coherent.
const HP_HZ: f32 = 350.0;
/// Side-channel level of the early-reflection decorrelator (~-24 dB).
const DECORR_MIX: f32 = 0.065;
/// Below -120 dB the delay lines are considered at rest.
const REST: f32 = 1.0e-6;

/// Player-perspective stereo placement for a key: -[`MAX_PLACE`] at A0, +[`MAX_PLACE`] at C8,
/// with a smooth odd cubic curve that opens up the middle octaves without hard-panning the extremes.
#[inline]
pub(crate) fn key_place(key: usize) -> f32 {
    let u = ((f32::from(FIRST_KEY) + key as f32 - 21.0) / 87.0 * 2.0 - 1.0).clamp(-1.0, 1.0);
    MAX_PLACE * u * (1.25 - 0.25 * u * u)
}

/// Constant-power direct gains `(l_dir, r_dir, l_far, r_far)` for a key at `place` with ITD
/// amount `itd` in `0.0..=1.0`. When `itd == 0.0`, `l_far == 0.0` and `r_far == 0.0` so mono
/// collapse is completely comb-free.
#[inline]
pub(crate) fn direct_gains(place: f32, itd: f32) -> (f32, f32, f32, f32) {
    let norm = 1.0 / sqrtf(1.0 + place * place);
    let l = norm * (1.0 - place);
    let r = norm * (1.0 + place);
    let far_frac = (place.abs() * (1.0 / MAX_PLACE)).min(1.0) * itd;
    if place < 0.0 {
        (l, r * (1.0 - far_frac), 0.0, r * far_frac)
    } else if place > 0.0 {
        (l * (1.0 - far_frac), r, l * far_frac, 0.0)
    } else {
        (l, r, 0.0, 0.0)
    }
}

/// Fixed-size, allocation-free stereo ITD delay and side-channel allpass decorrelator.
pub(crate) struct Stereo {
    far_l: [f32; ITD_LEN],
    far_r: [f32; ITD_LEN],
    itd_pos: usize,
    itd_delay: usize,
    itd_tail: usize,

    ap1: [f32; AP1_LEN],
    ap1_pos: usize,
    ap1_delay: usize,
    ap2: [f32; AP2_LEN],
    ap2_pos: usize,
    ap2_delay: usize,
    hp_lp: f32,
    hp_alpha: f32,
    decorr_tail: usize,
}

impl Stereo {
    pub(crate) fn new(rate: f32) -> Stereo {
        let itd_delay = ((ITD_SEC * rate) as usize).clamp(1, ITD_LEN - 1);
        let ap1_delay = ((AP1_SEC * rate) as usize).clamp(1, AP1_LEN - 1);
        let ap2_delay = ((AP2_SEC * rate) as usize).clamp(1, AP2_LEN - 1);
        let hp_alpha = (TAU * HP_HZ / rate).min(0.5);
        Stereo {
            far_l: [0.0; ITD_LEN],
            far_r: [0.0; ITD_LEN],
            itd_pos: 0,
            itd_delay,
            itd_tail: 0,
            ap1: [0.0; AP1_LEN],
            ap1_pos: 0,
            ap1_delay,
            ap2: [0.0; AP2_LEN],
            ap2_pos: 0,
            ap2_delay,
            hp_lp: 0.0,
            hp_alpha,
            decorr_tail: 0,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.far_l = [0.0; ITD_LEN];
        self.far_r = [0.0; ITD_LEN];
        self.itd_pos = 0;
        self.itd_tail = 0;
        self.ap1 = [0.0; AP1_LEN];
        self.ap1_pos = 0;
        self.ap2 = [0.0; AP2_LEN];
        self.ap2_pos = 0;
        self.hp_lp = 0.0;
        self.decorr_tail = 0;
    }

    #[inline]
    pub(crate) fn is_live(&self) -> bool {
        self.itd_tail > 0 || self.decorr_tail > 0
    }

    #[inline]
    pub(crate) fn decorr_live(&self) -> bool {
        self.decorr_tail > 0
    }

    /// Delays the far-mic contributions `far_l` / `far_r` by [`ITD_SEC`] and adds them into
    /// `left` / `right`.
    pub(crate) fn apply_itd(&mut self, far_l: &[f32], far_r: &[f32], left: &mut [f32], right: &mut [f32]) {
        let mut active = false;
        for (&fl, &fr) in far_l.iter().zip(far_r.iter()) {
            if fl.abs().max(fr.abs()) >= REST {
                active = true;
                break;
            }
        }
        if active {
            self.itd_tail = self.itd_delay;
        } else if self.itd_tail == 0 {
            return;
        }
        let n = left.len();
        let delay = self.itd_delay;
        let mut pos = self.itd_pos;
        for i in 0..n {
            let read = pos.wrapping_sub(delay) & ITD_MASK;
            left[i] += self.far_l[read];
            right[i] += self.far_r[read];
            self.far_l[pos] = far_l[i];
            self.far_r[pos] = far_r[i];
            pos = (pos + 1) & ITD_MASK;
        }
        self.itd_pos = pos;
        if !active {
            self.itd_tail = self.itd_tail.saturating_sub(n);
            if self.itd_tail == 0 {
                self.far_l = [0.0; ITD_LEN];
                self.far_r = [0.0; ITD_LEN];
                self.itd_pos = 0;
            }
        }
    }

    /// Runs the high-passed 2-stage allpass decorrelator in place on `buf` (input: mid signal,
    /// output: subtle decorrelated signal to add to the side channel).
    pub(crate) fn decorrelate(&mut self, buf: &mut [f32]) {
        let mut peak = 0.0f32;
        for &x in buf.iter() {
            peak = peak.max(x.abs());
        }
        if peak < REST && self.decorr_tail == 0 {
            buf.fill(0.0);
            return;
        }
        let n = buf.len();
        let (d1, d2) = (self.ap1_delay, self.ap2_delay);
        let (mut p1, mut p2) = (self.ap1_pos, self.ap2_pos);
        let (mut hp_lp, alpha) = (self.hp_lp, self.hp_alpha);
        let mut state_peak = peak;
        for sample in buf.iter_mut() {
            hp_lp += (*sample - hp_lp) * alpha;
            let hp = *sample - hp_lp;

            let r1 = p1.wrapping_sub(d1) & AP1_MASK;
            let tap1 = self.ap1[r1];
            let v1 = hp + AP_G * tap1;
            self.ap1[p1] = v1;
            let y1 = tap1 - AP_G * v1;
            p1 = (p1 + 1) & AP1_MASK;

            let r2 = p2.wrapping_sub(d2) & AP2_MASK;
            let tap2 = self.ap2[r2];
            let v2 = y1 + AP_G * tap2;
            self.ap2[p2] = v2;
            let y2 = tap2 - AP_G * v2;
            p2 = (p2 + 1) & AP2_MASK;

            state_peak = state_peak.max(y2.abs()).max(hp_lp.abs());
            *sample = y2 * DECORR_MIX;
        }
        self.ap1_pos = p1;
        self.ap2_pos = p2;
        self.hp_lp = hp_lp;
        if state_peak >= REST {
            self.decorr_tail = d1 + d2;
        } else {
            self.decorr_tail = self.decorr_tail.saturating_sub(n);
            if self.decorr_tail == 0 {
                self.ap1 = [0.0; AP1_LEN];
                self.ap1_pos = 0;
                self.ap2 = [0.0; AP2_LEN];
                self.ap2_pos = 0;
                self.hp_lp = 0.0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_placement_is_symmetric_monotonic_and_constant_power() {
        let mut prev = -1.0f32;
        for key in 9..=96 {
            let p = key_place(key);
            assert!(p > prev, "key {key}: {p} <= {prev}");
            prev = p;
            let (ld, rd, lf, rf) = direct_gains(p, 1.0);
            let l = ld + lf;
            let r = rd + rf;
            let energy = 0.5 * (l * l + r * r);
            assert!((energy - 1.0).abs() < 1.0e-5, "key {key}: energy {energy}");
        }
        assert!((key_place(9) + MAX_PLACE).abs() < 1.0e-5);
        assert!((key_place(96) - MAX_PLACE).abs() < 1.0e-5);
        // Zero ITD leaves far-mic buffers empty.
        for key in [9, 36, 48, 72, 96] {
            let (_, _, lf, rf) = direct_gains(key_place(key), 0.0);
            assert_eq!((lf, rf), (0.0, 0.0));
        }
    }

    #[test]
    fn itd_and_decorrelator_decay_to_rest() {
        let mut s = Stereo::new(48_000.0);
        let mut l = [0.0; 64];
        let mut r = [0.0; 64];
        let far_l = [0.0; 64];
        let mut far_r = [0.0; 64];
        far_r[0] = 1.0;
        s.apply_itd(&far_l, &far_r, &mut l, &mut r);
        assert!(s.is_live());
        // Impulse arrives at sample `itd_delay` (~21 samples at 48 kHz).
        assert_eq!(r[s.itd_delay], 1.0);
        assert_eq!(l[s.itd_delay], 0.0);
        far_r[0] = 0.0;
        s.apply_itd(&far_l, &far_r, &mut l, &mut r);
        assert!(!s.is_live());

        let mut buf = [0.0; 64];
        buf[0] = 1.0;
        s.decorrelate(&mut buf);
        assert!(s.decorr_live());
        for _ in 0..80 {
            buf.fill(0.0);
            s.decorrelate(&mut buf);
        }
        assert!(!s.is_live());
    }
}
