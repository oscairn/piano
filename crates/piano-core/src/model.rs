// SPDX-License-Identifier: AGPL-3.0-or-later
//! What makes one piano sound unlike another: the measures of its hammers, strings, dampers and soundboard.

use crate::math::{exp, ln, powf};
use crate::{FIRST_KEY, KEYS};

/// The most breakpoints of a [`Curve`], partials of a string and modes of a soundboard.
pub const CURVE_POINTS: usize = 12;
pub const PARTIALS: usize = 80;
pub const BOARD_MODES: usize = 96;
/// The places to listen from: player, close, stage, room.
pub const MICS: usize = 4;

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
    /// A strip of felt between hammers and strings, as an upright's practice pedal lowers and a felt piano keeps there.
    pub muffler: Option<Muffler>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Muffler {
    /// The strip's stiffness, times the hammer felt's.
    pub stiffness: f32,
    /// How much less the two felts give back than they took, where that is more than the hammer's own.
    pub loss: f32,
    /// How much wider the blow lands on the string.
    pub width: f32,
}

impl Hammer {
    /// The stiffness and loss of what meets the string, and how much wider it is than the hammer's felt.
    pub(crate) fn felt(&self, midi: f32) -> (f32, f32, f32) {
        let stiffness = self.stiffness.ratio(midi) as f32;
        let Some(m) = self.muffler else { return (stiffness, self.loss, 1.0) };
        // One behind the other, both felts bear the same force and their compressions add up.
        let exponent = self.exponent.linear(midi) as f32;
        (stiffness * powf(1.0 + powf(m.stiffness, -1.0 / exponent), -exponent), self.loss.max(m.loss), m.width)
    }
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
    /// How loud a bass string's phantom partials are, dB against the built-in model's.
    pub phantom: f32,
    pub duplex: Duplex,
}

/// The lengths of string beyond the bridge that ring with the piano.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Duplex {
    /// dB, against the built-in model's.
    pub level: f32,
    /// The first and last MIDI key that have one.
    pub from: u8,
    pub to: u8,
}

/// What one key has of its own, on top of the curves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Voicing {
    /// In place of the curve's.
    pub inharmonicity: Option<f32>,
    /// dB an octave above the first partial.
    pub brightness: f32,
    /// How long its strings ring, times the curve's.
    pub decay: f32,
    /// dB.
    pub level: f32,
    /// Cents.
    pub tuning: f32,
}

impl Voicing {
    pub const NONE: Voicing = Voicing { inharmonicity: None, brightness: 0.0, decay: 1.0, level: 0.0, tuning: 0.0 };
}

/// An electric grand's pickups, at the bridge end of its strings: they hear the string's force before any soundboard.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pickup {
    /// From 0, the piano in the air, to 1, the pickups alone.
    pub blend: f32,
    /// dB.
    pub level: f32,
}

impl Pickup {
    /// A piezo pickup hears every frequency alike but the lowest, which its load takes.
    pub(crate) fn hears(&self, hz: f64) -> f64 {
        let low = hz / 40.0;
        exp(f64::from(self.level) * core::f64::consts::LN_10 / 20.0) * low / crate::math::sqrt(1.0 + low * low)
    }
}

/// The key landing on its bed: one short resonance, as loud as the key is fast.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyBottom {
    /// Its peak at the fastest blow, dB; -60 and below is off.
    pub level: f32,
    pub hz: f32,
    /// Seconds to fall by 60 dB.
    pub decay: f32,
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
    /// How the resonances are heard from each of the [`MICS`].
    pub mics: [MicWeight; MICS],
}

/// dB at the board's lowest and highest resonance, those between in proportion to their pitch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MicWeight {
    pub low: f32,
    pub high: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Model {
    /// The first and last MIDI key it has, within [`FIRST_KEY`] and the [`KEYS`] from there.
    pub low_key: u8,
    pub high_key: u8,
    /// Each key's own, from [`FIRST_KEY`].
    pub voicing: [Voicing; KEYS],
    /// dB, to even out the keyboard.
    pub level: Curve,
    /// Cents away from equal temperament.
    pub stretch: Curve,
    pub hammer: Hammer,
    pub strings: Strings,
    pub damper: Damper,
    pub board: Board,
    /// None: heard in the air alone, as any grand or upright.
    pub pickup: Option<Pickup>,
    pub key_bottom: Option<KeyBottom>,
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
            low_key: 21,
            high_key: 108,
            voicing: [Voicing::NONE; KEYS],
            level: curve(&[(21.0, 0.0), (48.0, 1.0), (60.0, 2.0), (84.0, 4.0), (108.0, 5.0)]),
            stretch: curve(&[(21.0, -14.0), (36.0, -5.0), (55.0, 0.0), (72.0, 1.5), (90.0, 8.0), (108.0, 26.0)]),
            hammer: Hammer {
                mass: curve(&[(21.0, 9.0e-3), (36.0, 4.9e-3), (60.0, 2.97e-3), (84.0, 2.1e-3), (96.0, 1.6e-3), (108.0, 1.1e-3)]),
                stiffness: curve(&[(21.0, 2.5e8), (36.0, 4.0e8), (60.0, 6.0e9), (84.0, 8.0e11), (96.0, 5.0e12), (108.0, 2.0e13)]),
                exponent: curve(&[(21.0, 2.2), (36.0, 2.3), (60.0, 2.5), (96.0, 2.9), (108.0, 2.9)]),
                loss: 0.3,
                strike_point: curve(&[(21.0, 0.122), (60.0, 0.118), (84.0, 0.09), (108.0, 0.06)]),
                knock: 0.0,
                muffler: None,
            },
            strings: Strings {
                partials: PARTIALS,
                mass: curve(&[(21.0, 1.3e-1), (36.0, 3.5e-2), (60.0, 3.93e-3), (96.0, 4.7e-4), (108.0, 2.4e-4)]),
                inharmonicity: curve(&[(21.0, 3.5e-4), (40.0, 1.6e-4), (60.0, 4.0e-4), (84.0, 3.0e-3), (108.0, 1.5e-2)]),
                decay: curve(&[(21.0, 26.0), (36.0, 21.0), (60.0, 13.0), (84.0, 4.5), (108.0, 0.9)]),
                high_loss: 0.025,
                detune: curve(&[(21.0, 0.3), (40.0, 0.6), (72.0, 0.9), (108.0, 2.0)]),
                phantom: 0.0,
                duplex: Duplex { level: 0.0, from: 69, to: 108 },
            },
            damper: Damper { start: 0.35, end: 0.75, curve: 2.0, highest: 88, time: curve(&[(21.0, 0.45), (60.0, 0.16), (88.0, 0.08)]) },
            board: Board::spread(),
            pickup: None,
            key_bottom: None,
        }
    }
    /// The keys it has, counted from [`FIRST_KEY`].
    pub(crate) fn keys(&self) -> core::ops::Range<usize> {
        let at = |midi: u8| usize::from(midi.saturating_sub(FIRST_KEY)).min(KEYS);
        at(self.low_key)..at(self.high_key.saturating_add(1))
    }
    /// A key's level in dB, and its place in cents away from equal temperament.
    pub(crate) fn level_of(&self, key: usize) -> f64 {
        self.level.linear(f32::from(FIRST_KEY) + key as f32) + f64::from(self.voicing[key].level)
    }
    pub(crate) fn cents_of(&self, key: usize) -> f64 {
        self.stretch.linear(f32::from(FIRST_KEY) + key as f32) + f64::from(self.voicing[key].tuning)
    }
}

impl Board {
    /// The built-in model's, chosen, not measured.
    pub const MICS: [MicWeight; MICS] =
        [MicWeight { low: 0.0, high: 0.0 }, MicWeight { low: -3.0, high: 2.0 }, MicWeight { low: 1.5, high: 0.0 }, MicWeight { low: 4.0, high: 1.0 }];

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
            let hz = 58.0 * powf(3000.0 / 58.0, place.clamp(0.0, 1.0));
            let sign = if random() < 0.0 { -1.0 } else { 1.0 };
            let balance = 0.6 * random();
            *mode = BoardMode { hz, decay: 0.42 * powf(hz / 100.0, -0.42), left: sign * (1.0 - balance), right: sign * (1.0 + balance) };
        }
        Board { modes, len: BOARD_MODES, mics: Board::MICS }
    }
}
