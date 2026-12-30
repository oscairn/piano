// SPDX-License-Identifier: AGPL-3.0-or-later
//! Low shelf, middle bell and high shelf (R. Bristow-Johnson's equalizer cookbook), in stereo.

use crate::math::{cosf, exp2f, madd, sinf, sqrtf};
use core::f32::consts::{SQRT_2, TAU};

const LOW_HZ: f32 = 180.0;
const HIGH_HZ: f32 = 3500.0;

#[derive(Clone, Copy, PartialEq)]
pub struct Settings {
    pub low_db: f32,
    pub mid_db: f32,
    pub mid_hz: f32,
    pub high_db: f32,
}

#[derive(Clone, Copy, Default)]
struct Band {
    b: [f32; 3],
    a: [f32; 2],
    z: [[f32; 2]; 2],
    /// At 0 dB, with nothing left in it.
    idle: bool,
}

impl Band {
    fn set(&mut self, b: [f32; 3], a: [f32; 3]) {
        let k = 1.0 / a[0];
        self.b = b.map(|x| x * k);
        self.a = [a[1] * k, a[2] * k];
    }
    /// `side` is 1 for the low shelf and -1 for the high one.
    fn shelf(&mut self, hz: f32, db: f32, side: f32, rate: f32) {
        let max_hz = (0.45 * rate).max(10.0);
        let hz = if hz.is_finite() { hz.clamp(10.0, max_hz) } else { max_hz.min(1000.0) };
        let db = if db.is_finite() { db.clamp(-48.0, 48.0) } else { 0.0 };
        let a = exp2f(db * 0.083_048_2);
        let (sin, cos) = (sinf(TAU * hz / rate), side * cosf(TAU * hz / rate));
        let k = sqrtf(a) * SQRT_2 * sin;
        let (up, down) = (a + 1.0, a - 1.0);
        self.set(
            [a * (up - down * cos + k), side * 2.0 * a * (down - up * cos), a * (up - down * cos - k)],
            [up + down * cos + k, side * -2.0 * (down + up * cos), up + down * cos - k],
        );
    }
    fn bell(&mut self, hz: f32, db: f32, rate: f32) {
        let max_hz = (0.45 * rate).max(10.0);
        let hz = if hz.is_finite() { hz.clamp(10.0, max_hz) } else { max_hz.min(1000.0) };
        let db = if db.is_finite() { db.clamp(-48.0, 48.0) } else { 0.0 };
        let a = exp2f(db * 0.083_048_2);
        let (sin, cos) = (sinf(TAU * hz / rate), cosf(TAU * hz / rate));
        let alpha = sin / 1.6;
        self.set([1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a], [1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a]);
    }
    fn run(&mut self, channel: usize, samples: &mut [f32]) {
        let (b, a, [mut z0, mut z1]) = (self.b, self.a, self.z[channel]);
        for x in samples {
            let y = madd(b[0], *x, z0);
            z0 = madd(b[1], *x, z1) - a[0] * y;
            z1 = b[2] * *x - a[1] * y;
            *x = y;
        }
        self.z[channel] = [z0, z1];
    }
}

pub struct Eq {
    rate: f32,
    now: Settings,
    bands: [Band; 3],
}

impl Eq {
    pub fn new(rate: f32) -> Eq {
        let now = Settings { low_db: 0.0, mid_db: 0.0, mid_hz: 1000.0, high_db: 0.0 };
        Eq { rate, now, bands: [Band { idle: true, ..Band::default() }; 3] }
    }
    pub fn clear(&mut self) {
        for b in &mut self.bands {
            b.z = [[0.0; 2]; 2];
        }
    }
    pub fn run(&mut self, to: Settings, left: &mut [f32], right: &mut [f32]) {
        if to != self.now || self.bands[0].b[0] == 0.0 {
            self.now = to;
            self.bands[0].shelf(LOW_HZ, to.low_db, 1.0, self.rate);
            self.bands[1].bell(to.mid_hz, to.mid_db, self.rate);
            self.bands[2].shelf(HIGH_HZ, to.high_db, -1.0, self.rate);
        }
        for (band, db) in self.bands.iter_mut().zip([to.low_db, to.mid_db, to.high_db]) {
            // A band that reaches 0 dB runs on until the instrument is silent, so it leaves without a click.
            band.idle = db == 0.0 && (band.idle || band.z == [[0.0; 2]; 2]);
            if !band.idle {
                band.run(0, left);
                band.run(1, right);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The gain, in dB, at a frequency.
    fn at(hz: f32, settings: Settings) -> f32 {
        let mut eq = Eq::new(48_000.0);
        let mut l: Vec<f32> = (0..48_000).map(|i| (TAU * hz * i as f32 / 48_000.0).sin()).collect();
        let mut r = l.clone();
        eq.run(settings, &mut l, &mut r);
        assert_eq!(l, r);
        10.0 * (l[24_000..].iter().map(|x| x * x).sum::<f32>() / 12_000.0).log10()
    }

    #[test]
    fn each_band_moves_its_own_range() {
        let flat = Settings { low_db: 0.0, mid_db: 0.0, mid_hz: 1000.0, high_db: 0.0 };
        let near = |a: f32, b: f32| assert!((a - b).abs() < 0.3, "{a} dB, not {b}");
        near(at(1000.0, flat), 0.0);
        near(at(30.0, Settings { low_db: 9.0, ..flat }), 9.0);
        near(at(8000.0, Settings { low_db: 9.0, ..flat }), 0.0);
        near(at(1000.0, Settings { mid_db: -6.0, ..flat }), -6.0);
        near(at(15000.0, Settings { high_db: 6.0, ..flat }), 6.0);
        near(at(60.0, Settings { high_db: 6.0, ..flat }), 0.0);
    }
}
