// SPDX-License-Identifier: AGPL-3.0-or-later
//! The parameters (docs/parameters.md). An id is the plugin's forever: saved sounds keep values by it.
use oscairn_piano_core as core;
use oscairn_plugin::sys::oscairn_role::*;
use oscairn_plugin::{Param, Params};

pub mod id {
    pub const LEVEL: u32 = 1;
    pub const POLYPHONY: u32 = 2;
    pub const FINE_TUNE: u32 = 3;
    pub const VELOCITY_CURVE: u32 = 4;
    pub const HARDNESS: u32 = 5;
    pub const STRIKE_POINT: u32 = 6;
    pub const KNOCK: u32 = 7;
    pub const DETUNE: u32 = 8;
    pub const DECAY: u32 = 9;
    pub const STRETCH: u32 = 10;
    pub const RESONANCE: u32 = 11;
    pub const BOARD: u32 = 12;
    pub const BOARD_DECAY: u32 = 13;
    pub const WIDTH: u32 = 14;
    pub const PEDAL_RESONANCE: u32 = 15;
    pub const HALF_PEDAL: u32 = 16;
    pub const SOFT_DEPTH: u32 = 17;
    pub const DAMPER_NOISE: u32 = 18;
    pub const PEDAL_NOISE: u32 = 19;
    pub const TONE: u32 = 20;
    pub const LOW: u32 = 21;
    pub const MID: u32 = 22;
    pub const MID_HZ: u32 = 23;
    pub const HIGH: u32 = 24;
    pub const LID: u32 = 25;
    pub const MIC: u32 = 26;
}
use id::*;

const fn percent(id: u32, name: &'static str, min: f64, max: f64, default: f64) -> Param {
    Param::new(id, name, min, max, default).unit("%")
}
/// A level against the model's own; the lowest value is off.
const fn level(id: u32, name: &'static str) -> Param {
    Param::new(id, name, -60.0, 12.0, 0.0).unit("dB")
}

/// In the order of their ids, which [`read`] relies on.
pub const PARAMS: &[Param] = &[
    level(LEVEL, "Level").module("Piano").role(OSCAIRN_ROLE_LEVEL).priority(1),
    Param::new(POLYPHONY, "Polyphony Limit", 1.0, core::MAX_POLYPHONY as f64, core::MAX_POLYPHONY as f64).stepped().module("Piano").priority(23),
    Param::new(FINE_TUNE, "Fine Tune", -100.0, 100.0, 0.0).unit("cents").module("Piano").priority(12),
    percent(VELOCITY_CURVE, "Velocity Curve", -100.0, 100.0, 0.0).module("Hammer").priority(6),
    percent(HARDNESS, "Hammer Hardness", -100.0, 100.0, 0.0).module("Hammer").priority(3),
    percent(STRIKE_POINT, "Strike Point", 50.0, 200.0, 100.0).module("Hammer").priority(13),
    level(KNOCK, "Hammer Knock").module("Hammer").priority(14),
    percent(DETUNE, "Unison Detune", 0.0, 400.0, 100.0).module("Strings").priority(7),
    percent(DECAY, "String Decay", 25.0, 400.0, 100.0).module("Strings").priority(8),
    percent(STRETCH, "Tuning Stretch", 0.0, 200.0, 100.0).module("Strings").priority(15),
    level(RESONANCE, "String Resonance").module("Strings").priority(4),
    level(BOARD, "Soundboard").module("Soundboard").priority(5),
    percent(BOARD_DECAY, "Board Decay", 25.0, 400.0, 100.0).module("Soundboard").priority(16),
    percent(WIDTH, "Stereo Width", 0.0, 200.0, 100.0).module("Soundboard").priority(11),
    level(PEDAL_RESONANCE, "Pedal Resonance").module("Pedals").priority(17),
    percent(HALF_PEDAL, "Half-Pedal Point", -30.0, 30.0, 0.0).module("Pedals").priority(18),
    percent(SOFT_DEPTH, "Soft Pedal Depth", 0.0, 100.0, 100.0).module("Pedals").priority(19),
    level(DAMPER_NOISE, "Damper Noise").module("Pedals").priority(20),
    level(PEDAL_NOISE, "Pedal Noise").module("Pedals").priority(21),
    percent(TONE, "Tone", -100.0, 100.0, 0.0).module("Tone").priority(2),
    Param::new(LOW, "Low", -12.0, 12.0, 0.0).unit("dB").module("Tone").role(OSCAIRN_ROLE_LOW_GAIN).priority(9),
    Param::new(MID, "Mid", -12.0, 12.0, 0.0).unit("dB").module("Tone").role(OSCAIRN_ROLE_MID_GAIN).priority(22),
    Param::new(MID_HZ, "Mid Frequency", 200.0, 4000.0, 1000.0).unit("Hz").module("Tone").role(OSCAIRN_ROLE_MID_FREQUENCY).priority(24),
    Param::new(HIGH, "High", -12.0, 12.0, 0.0).unit("dB").module("Tone").role(OSCAIRN_ROLE_HIGH_GAIN).priority(10),
    percent(LID, "Lid", 0.0, 100.0, 100.0).module("Soundboard").priority(25),
    Param::new(MIC, "Mic Position", 0.0, 3.0, 0.0).labels(&["Player", "Close", "Stage", "Room"]).module("Soundboard").priority(26),
];

/// The values as the instrument takes them.
pub fn read(values: &Params) -> core::Params {
    let at = |id: u32| values.at(id as usize - 1) as f32;
    let ratio = |id: u32| at(id) * 0.01;
    core::Params {
        level_db: at(LEVEL),
        polyphony: at(POLYPHONY) as usize,
        fine_tune_cents: at(FINE_TUNE),
        velocity_curve: ratio(VELOCITY_CURVE),
        hardness: ratio(HARDNESS),
        strike_point: ratio(STRIKE_POINT),
        knock_db: at(KNOCK),
        detune: ratio(DETUNE),
        decay: ratio(DECAY),
        stretch: ratio(STRETCH),
        resonance_db: at(RESONANCE),
        board_db: at(BOARD),
        board_decay: ratio(BOARD_DECAY),
        width: ratio(WIDTH),
        lid: ratio(LID),
        mic: at(MIC) as usize,
        pedal_resonance_db: at(PEDAL_RESONANCE),
        half_pedal: ratio(HALF_PEDAL),
        soft_depth: ratio(SOFT_DEPTH),
        damper_noise_db: at(DAMPER_NOISE),
        pedal_noise_db: at(PEDAL_NOISE),
        tone: ratio(TONE),
        low_db: at(LOW),
        mid_db: at(MID),
        mid_hz: at(MID_HZ),
        high_db: at(HIGH),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_follow_the_table_and_the_defaults_are_the_instruments_own() {
        for (i, p) in PARAMS.iter().enumerate() {
            assert_eq!(p.id as usize, i + 1, "{}", p.name);
        }
        assert_eq!(read(&Params::new(PARAMS)), core::Params::default());
    }
}
