// SPDX-License-Identifier: AGPL-3.0-or-later
//! What makes one piano sound unlike another: the measures of its hammers, strings, dampers and soundboard.

use crate::math::{exp, ln};

/// The most breakpoints of a [`Curve`], partials of a string and modes of a soundboard.
pub const CURVE_POINTS: usize = 12;
pub const PARTIALS: usize = 80;
pub const BOARD_MODES: usize = 96;

/// A value along the keyboard: breakpoints `(MIDI key, value)` in rising key order, held flat past the ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Curve {
    points: [(f32, f32); CURVE_POINTS],
    len: usize,
}

impl Curve {
    /// None unless there are 1 to [`CURVE_POINTS`] points in rising key order.
    pub const fn new(from: &[(f32, f32)]) -> Option<Curve> {
        if from.is_empty() || from.len() > CURVE_POINTS {
            return None;
        }
        let mut points = [(0.0, 0.0); CURVE_POINTS];
        let mut i = 0;
        while i < from.len() {
            if i > 0 && from[i].0 <= from[i - 1].0 {
                return None;
            }
            points[i] = from[i];
            i += 1;
        }
        Some(Curve { points, len: from.len() })
    }
    fn with(&self, key: f32, between: impl Fn(f64, f64, f64) -> f64) -> f64 {
        let points = &self.points[..self.len];
        let next = points.iter().position(|p| p.0 > key).unwrap_or(self.len);
        if next == 0 || next == self.len {
            return f64::from(points[next.min(self.len - 1)].1);
        }
        let (a, b) = (points[next - 1], points[next]);
        between(f64::from(a.1), f64::from(b.1), f64::from((key - a.0) / (b.0 - a.0)))
    }
    /// Straight lines between the points.
    pub fn linear(&self, key: f32) -> f64 {
        self.with(key, |a, b, t| a + (b - a) * t)
    }
    /// Equal ratios between the points, for values above 0.
    pub fn ratio(&self, key: f32) -> f64 {
        self.with(key, |a, b, t| exp(ln(a) + (ln(b) - ln(a)) * t))
    }
}

/// The felt hammer, as the share of it that meets one string.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hammer {
    /// kg.
    pub mass: Curve,
    /// The felt's force at a compression of x meters: `stiffness * x ^ exponent`, newtons.
    pub stiffness: Curve,
    pub exponent: Curve,
    /// How much less the felt gives back than it took, 0 to 0.9.
    pub loss: f32,
    /// Where it strikes, as a fraction of the string's length.
    pub strike_point: Curve,
    /// The blow heard through the soundboard, dB.
    pub knock: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Strings {
    /// Partials a string has at most, up to [`PARTIALS`].
    pub partials: usize,
    /// kg, of one string.
    pub mass: Curve,
    /// B in the partials' `n * f0 * sqrt(1 + B * n^2)`.
    pub inharmonicity: Curve,
    /// Seconds in which the first partial falls by 60 dB.
    pub decay: Curve,
    /// How much sooner high partials die: added to `1 / decay` for each kHz squared.
    pub high_loss: f32,
    /// Cents between the strings of a unison.
    pub detune: Curve,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Damper {
    /// Pedal positions, 0 to 1, where the dampers begin to lift and have left the strings.
    pub start: f32,
    pub end: f32,
    /// How the damping falls between them: `(1 - lift) ^ curve`.
    pub curve: f32,
    /// The highest MIDI key that has a damper.
    pub highest: u8,
    /// Seconds in which a fully damped string falls by 60 dB.
    pub time: Curve,
}

/// A resonance of the soundboard: Hz, seconds to fall by 60 dB, and its share in each channel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoardMode {
    pub hz: f32,
    pub decay: f32,
    pub left: f32,
    pub right: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Board {
    pub modes: [BoardMode; BOARD_MODES],
    /// How many of `modes` there are.
    pub len: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Model {
    /// dB, to even out the keyboard.
    pub level: Curve,
    /// Cents away from equal temperament.
    pub stretch: Curve,
    pub hammer: Hammer,
    pub strings: Strings,
    pub damper: Damper,
    pub board: Board,
}

const fn curve(points: &[(f32, f32)]) -> Curve {
    match Curve::new(points) {
        Some(c) => c,
        None => panic!("a curve's points are out of order"),
    }
}

impl Model {
    /// The built-in Oscairn piano: a neutral grand, no one instrument. Hammers and strings are in the range of
    /// published measurements of grand pianos; levels and soundboard are chosen for an even sound, not measured.
    pub fn oscairn() -> Model {
        Model {
            level: curve(&[(21.0, 0.0), (48.0, 1.0), (60.0, 2.0), (84.0, 4.0), (108.0, 5.0)]),
            stretch: curve(&[(21.0, -14.0), (36.0, -5.0), (55.0, 0.0), (72.0, 1.5), (90.0, 8.0), (108.0, 26.0)]),
            hammer: Hammer {
                mass: curve(&[(21.0, 9.0e-3), (36.0, 4.9e-3), (60.0, 2.97e-3), (84.0, 2.1e-3), (96.0, 1.6e-3), (108.0, 1.1e-3)]),
                stiffness: curve(&[(21.0, 2.5e8), (36.0, 4.0e8), (60.0, 6.0e9), (84.0, 8.0e11), (96.0, 5.0e12), (108.0, 2.0e13)]),
                exponent: curve(&[(21.0, 2.2), (36.0, 2.3), (60.0, 2.5), (96.0, 2.9), (108.0, 2.9)]),
                loss: 0.3,
                strike_point: curve(&[(21.0, 0.122), (60.0, 0.118), (84.0, 0.09), (108.0, 0.06)]),
                knock: 0.0,
            },
            strings: Strings {
                partials: PARTIALS,
                mass: curve(&[(21.0, 1.3e-1), (36.0, 3.5e-2), (60.0, 3.93e-3), (96.0, 4.7e-4), (108.0, 2.4e-4)]),
                inharmonicity: curve(&[(21.0, 3.5e-4), (40.0, 1.6e-4), (60.0, 4.0e-4), (84.0, 3.0e-3), (108.0, 1.5e-2)]),
                decay: curve(&[(21.0, 26.0), (36.0, 21.0), (60.0, 13.0), (84.0, 4.5), (108.0, 0.9)]),
                high_loss: 0.025,
                detune: curve(&[(21.0, 0.3), (40.0, 0.6), (72.0, 0.9), (108.0, 2.0)]),
            },
            damper: Damper { start: 0.35, end: 0.75, curve: 2.0, highest: 88, time: curve(&[(21.0, 0.45), (60.0, 0.16), (88.0, 0.08)]) },
            board: Board::spread(),
        }
    }
}

impl Board {
    /// Resonances spread over 58 Hz to 3 kHz, closer together and shorter toward the top, each a little off a
    /// regular place and with its own balance: the pattern of no particular board.
    fn spread() -> Board {
        let mut modes = [BoardMode { hz: 0.0, decay: 0.1, left: 0.0, right: 0.0 }; BOARD_MODES];
        let mut seed = 0x2545_f491u32;
        let mut random = || {
            seed = crate::engine::next_random(seed);
            seed as f32 / u32::MAX as f32 * 2.0 - 1.0
        };
        for (i, mode) in modes.iter_mut().enumerate() {
            let place = (i as f32 + 0.35 * random()) / (BOARD_MODES - 1) as f32;
            let hz = 58.0 * crate::math::powf(3000.0 / 58.0, place.clamp(0.0, 1.0));
            let sign = if random() < 0.0 { -1.0 } else { 1.0 };
            let balance = 0.6 * random();
            *mode = BoardMode { hz, decay: 0.42 * crate::math::powf(hz / 100.0, -0.42), left: sign * (1.0 - balance), right: sign * (1.0 + balance) };
        }
        Board { modes, len: BOARD_MODES }
    }
}
