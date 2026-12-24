// SPDX-License-Identifier: AGPL-3.0-or-later
//! Sampled note playback for `"sampled"` and `"hybrid"` piano models, and [`AnySource`] which switches between
//! modeled and sampled backends at runtime without allocating on the audio thread.

use crate::math::{exp, exp2f, gain, powf};
use crate::model::Model;
use crate::source::{Source, Strike};
use crate::strings::{Modeled, StringTables};
use crate::{FIRST_KEY, KEYS};
use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use core::f64::consts::LN_10;
use oscairn_sample_playback::view::GUARD_PRE;
use oscairn_sample_playback::SampleView;

/// Which backend a model uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Modeled,
    Hybrid,
    Sampled,
}

/// The largest playback step allowed by `SampleView`'s guard frames, in source frames per output frame.
const MAX_STEP: f32 = 32.0;
/// Envelope threshold (-110 dB) below which a sampled voice is considered silent.
const SILENT: f32 = 3.0e-6;
/// Seconds to crossfade out a previous slot when a key is re-struck.
const RESTRIKE_FADE: f32 = 0.004;

/// One key/velocity region from an `.owf` waveform.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SampleRegion {
    pub key_lo: u8,
    pub key_hi: u8,
    pub vel_lo: u8,
    pub vel_hi: u8,
    pub root: u8,
    pub transpose: i8,
    /// Fine tuning in cents.
    pub tune_cents: f32,
    /// Linear region gain.
    pub gain: f32,
    /// Stereo pan, -1 to 1.
    pub pan: f32,
    /// First frame to play.
    pub start: u32,
    /// End frame (exclusive); 0 means end of sample.
    pub end: u32,
    pub loop_start: u32,
    pub loop_end: u32,
    pub looped: bool,
    /// Index into [`SampleBank::samples`].
    pub sample: u16,
}

/// Decoded samples and key/velocity regions for a sampled or hybrid model.
#[derive(Clone, Default)]
pub struct SampleBank {
    pub samples: Vec<SampleView>,
    pub regions: Vec<SampleRegion>,
    /// Optional una corda (soft pedal) regions.
    pub soft_regions: Vec<SampleRegion>,
}

impl SampleBank {
    /// Total bytes of PCM sample buffers held in memory.
    pub fn bytes(&self) -> u64 {
        self.samples.iter().flat_map(SampleView::buffers).map(|b| b.len() as u64 * 2).sum()
    }

    /// Selects the best region for `midi` (0..=127), `vel` (1..=127), and soft pedal state.
    pub fn select(&self, midi: u8, vel: u8, soft: bool) -> Option<&SampleRegion> {
        let list = if soft && !self.soft_regions.is_empty() { &self.soft_regions } else { &self.regions };
        if list.is_empty() {
            return None;
        }
        // Exact key + velocity match first.
        if let Some(r) = list.iter().find(|r| (r.key_lo..=r.key_hi).contains(&midi) && (r.vel_lo..=r.vel_hi).contains(&vel)) {
            return Some(r);
        }
        // Nearest velocity within matching key range.
        let vel_dist = |r: &SampleRegion| {
            if vel < r.vel_lo {
                u16::from(r.vel_lo - vel)
            } else if vel > r.vel_hi {
                u16::from(vel - r.vel_hi)
            } else {
                0
            }
        };
        if let Some(r) = list.iter().filter(|r| (r.key_lo..=r.key_hi).contains(&midi)).min_by_key(|r| vel_dist(r)) {
            return Some(r);
        }
        // Nearest key range, then nearest velocity.
        let key_dist = |r: &SampleRegion| {
            if midi < r.key_lo {
                u16::from(r.key_lo - midi)
            } else if midi > r.key_hi {
                u16::from(midi - r.key_hi)
            } else {
                0
            }
        };
        list.iter().min_by_key(|r| (key_dist(r), vel_dist(r)))
    }
}

/// Prepared sample playback tables, constructed off the audio thread.
pub struct SampleTables {
    pub bank: SampleBank,
    pub level: [f32; KEYS],
    pub rate: f32,
}

impl SampleTables {
    pub fn new(model: &Model, bank: SampleBank, rate: f64) -> SampleTables {
        let mut level = [1.0; KEYS];
        for (key, out) in level.iter_mut().enumerate() {
            let midi = f32::from(FIRST_KEY) + key as f32;
            *out = gain(model.level.linear(midi) as f32);
        }
        SampleTables { bank, level, rate: rate as f32 }
    }
}

#[derive(Clone, Copy)]
struct Slot {
    active: bool,
    fading: bool,
    sample: u16,
    frame: u32,
    frac: f32,
    step: f32,
    end: u32,
    loop_start: u32,
    loop_end: u32,
    looped: bool,
    gain: f32,
    env: f32,
    decay_factor: f32,
    fade: f32,
    fade_step: f32,
    lp_state: f32,
    lp_alpha: f32,
}

const EMPTY_SLOT: Slot = Slot {
    active: false,
    fading: false,
    sample: 0,
    frame: 0,
    frac: 0.0,
    step: 1.0,
    end: 0,
    loop_start: 0,
    loop_end: 0,
    looped: false,
    gain: 0.0,
    env: 0.0,
    decay_factor: 1.0,
    fade: 1.0,
    fade_step: 0.0,
    lp_state: 0.0,
    lp_alpha: 1.0,
};

#[derive(Clone, Copy)]
struct KeySlots {
    slots: [Slot; 2],
}

const EMPTY_KEY: KeySlots = KeySlots { slots: [EMPTY_SLOT; 2] };

/// 4-point Catmull-Rom cubic Hermite interpolation.
#[inline]
fn cubic(y: [f32; 4], t: f32) -> f32 {
    let a = -0.5 * y[0] + 1.5 * y[1] - 1.5 * y[2] + 0.5 * y[3];
    let b = y[0] - 2.5 * y[1] + 2.0 * y[2] - 0.5 * y[3];
    let c = -0.5 * y[0] + 0.5 * y[2];
    ((a * t + b) * t + c) * t + y[1]
}

/// Multi-velocity sample playback source for `"sampled"` and `"hybrid"` piano models.
pub struct Sampled {
    keys: Box<[KeySlots]>,
}

impl Sampled {
    pub const HEAP: usize = KEYS * size_of::<KeySlots>();

    fn render_slot(slot: &mut Slot, bank: &SampleBank, damping: f32, out: &mut [f32]) -> bool {
        if !slot.active {
            return false;
        }
        let Some(view) = bank.samples.get(usize::from(slot.sample)) else {
            slot.active = false;
            return false;
        };
        let Some(data) = view.buffers().next() else {
            slot.active = false;
            return false;
        };
        let c = usize::from(view.channels());
        let total = view.frames();
        let end = if slot.end == 0 || slot.end > total { total } else { slot.end };
        let looped = slot.looped && slot.loop_end > slot.loop_start && slot.loop_end <= end;
        let step = slot.step;
        let damp = damping * slot.decay_factor;
        let alpha = slot.lp_alpha;
        let mut lp = slot.lp_state;

        for dst in out.iter_mut() {
            if !looped && slot.frame >= end {
                slot.active = false;
                break;
            }
            if slot.fading {
                slot.fade -= slot.fade_step;
                if slot.fade <= 0.0 {
                    slot.fade = 0.0;
                    slot.active = false;
                    break;
                }
            }
            slot.env *= damp;
            if slot.env < SILENT {
                slot.active = false;
                break;
            }
            let at = |k: u32| -> f32 {
                let mut x = slot.frame + k;
                if looped && x > slot.loop_end {
                    x = slot.loop_start + 1 + (x - slot.loop_end - 1) % (slot.loop_end - slot.loop_start);
                }
                let idx = (GUARD_PRE as usize - 1 + x as usize) * c;
                if c == 2 {
                    0.5 * (f32::from(data[idx]) + f32::from(data[idx + 1])) * (1.0 / 32768.0)
                } else {
                    f32::from(data[idx]) * (1.0 / 32768.0)
                }
            };
            let mut s = cubic([at(0), at(1), at(2), at(3)], slot.frac);
            if alpha < 1.0 {
                lp += (s - lp) * alpha;
                s = lp;
            }
            *dst += s * slot.gain * slot.env * slot.fade;

            slot.frac += step;
            let whole = slot.frac as u32;
            slot.frac -= whole as f32;
            slot.frame += whole;
            if looped && slot.frame >= slot.loop_end {
                slot.frame = slot.loop_start + (slot.frame - slot.loop_end) % (slot.loop_end - slot.loop_start);
            }
        }
        slot.lp_state = lp;
        slot.active
    }
}

impl Source for Sampled {
    type Tables = SampleTables;

    fn new() -> Sampled {
        Sampled { keys: vec![EMPTY_KEY; KEYS].into_boxed_slice() }
    }

    fn strike(&mut self, key: usize, tables: &SampleTables, strike: &Strike) {
        let midi = FIRST_KEY + key as u8;
        let vel = ((strike.touch * 127.0) + 0.5) as i32;
        let vel = vel.clamp(1, 127) as u8;
        let use_soft_layer = strike.soft >= 0.5 && !tables.bank.soft_regions.is_empty();
        let Some(region) = tables.bank.select(midi, vel, use_soft_layer) else { return };
        let Some(view) = tables.bank.samples.get(usize::from(region.sample)) else { return };

        let ks = &mut self.keys[key];
        let fade_step = 1.0 / (RESTRIKE_FADE * tables.rate).max(1.0);
        // Any currently active slot fades out smoothly on re-strike.
        for s in &mut ks.slots {
            if s.active {
                s.fading = true;
                s.fade_step = fade_step;
            }
        }
        // Pick an inactive slot, or the quieter fading slot.
        let slot = if !ks.slots[0].active {
            &mut ks.slots[0]
        } else if !ks.slots[1].active {
            &mut ks.slots[1]
        } else if ks.slots[0].env * ks.slots[0].fade <= ks.slots[1].env * ks.slots[1].fade {
            &mut ks.slots[0]
        } else {
            &mut ks.slots[1]
        };

        let semitones = f32::from(midi) - f32::from(region.root) + f32::from(region.transpose) + region.tune_cents * 0.01;
        let pitch = exp2f(semitones / 12.0) * strike.tune;
        let step = (pitch * view.rate() / tables.rate).clamp(0.01, MAX_STEP);

        // Smooth velocity scaling within the matched layer.
        let vel_norm = (f32::from(vel) / f32::from(region.vel_hi.max(1))).clamp(0.05, 1.0);
        let vel_gain = powf(vel_norm, 1.4);
        // Soft pedal attenuates gently when there is no dedicated una corda layer.
        let soft_gain = if use_soft_layer { 1.0 } else { 1.0 - 0.25 * strike.soft };
        let level = region.gain * vel_gain * tables.level[key] * soft_gain;

        // Optional decay adjustment (shorter when decay < 1, or gentle natural decay on looped samples).
        let decay_factor = if strike.decay < 0.999 {
            let t60 = (8.0 * strike.decay).max(0.1);
            exp(-3.0 * LN_10 / (f64::from(t60) * f64::from(tables.rate))) as f32
        } else if region.looped {
            exp(-3.0 * LN_10 / (16.0 * f64::from(tables.rate))) as f32
        } else {
            1.0
        };

        // Gentle one-pole lowpass for una corda / soft hardness.
        let lp_alpha = if strike.soft > 0.01 && !use_soft_layer {
            let fc = 2200.0 + (1.0 - strike.soft) * 14_000.0;
            (core::f32::consts::TAU * fc / tables.rate).min(1.0)
        } else if strike.hardness < 0.95 {
            let fc = 1800.0 + strike.hardness * 14_000.0;
            (core::f32::consts::TAU * fc / tables.rate).min(1.0)
        } else {
            1.0
        };

        let total = view.frames();
        let start = region.start.min(total.saturating_sub(1));
        let end = if region.end == 0 || region.end > total { total } else { region.end };

        *slot = Slot {
            active: true,
            fading: false,
            sample: region.sample,
            frame: start,
            frac: 0.0,
            step,
            end,
            loop_start: region.loop_start,
            loop_end: region.loop_end,
            looped: region.looped,
            gain: level,
            env: 1.0,
            decay_factor,
            fade: 1.0,
            fade_step: 0.0,
            lp_state: 0.0,
            lp_alpha,
        };
    }

    fn render(&mut self, key: usize, tables: &SampleTables, damping: f32, out: &mut [f32], _knock: &mut [f32]) -> bool {
        let ks = &mut self.keys[key];
        let a = Self::render_slot(&mut ks.slots[0], &tables.bank, damping, out);
        let b = Self::render_slot(&mut ks.slots[1], &tables.bank, damping, out);
        a || b
    }

    fn scale(&mut self, key: usize, gain: f32) {
        let ks = &mut self.keys[key];
        for s in &mut ks.slots {
            if gain == 0.0 {
                s.active = false;
                s.env = 0.0;
            } else {
                s.env *= gain;
            }
        }
    }

    fn reset(&mut self) {
        self.keys.fill(EMPTY_KEY);
    }

    fn on_model_change(&mut self) {
        self.reset();
    }
}

/// Prepared tables for either a modeled or sampled/hybrid piano.
pub enum AnyTables {
    Modeled(StringTables),
    Sampled(Box<SampleTables>),
}

impl AnyTables {
    /// Bytes of PCM sample buffers held by this model (0 for modeled).
    pub fn sample_bytes(&self) -> u64 {
        match self {
            AnyTables::Modeled(_) => 0,
            AnyTables::Sampled(t) => t.bank.bytes(),
        }
    }
}

/// Runtime-switchable source supporting `"modeled"`, `"hybrid"`, and `"sampled"` models in one [`crate::Engine`].
pub struct AnySource {
    modeled: Modeled,
    sampled: Sampled,
    active: [SourceKind; KEYS],
}

impl AnySource {
    pub const HEAP: usize = Modeled::HEAP + Sampled::HEAP;
}

impl Source for AnySource {
    type Tables = AnyTables;

    fn new() -> AnySource {
        AnySource { modeled: Modeled::new(), sampled: Sampled::new(), active: [SourceKind::Modeled; KEYS] }
    }

    fn strike(&mut self, key: usize, tables: &AnyTables, strike: &Strike) {
        match tables {
            AnyTables::Modeled(t) => {
                self.sampled.scale(key, 0.0);
                self.active[key] = SourceKind::Modeled;
                self.modeled.strike(key, t, strike);
            }
            AnyTables::Sampled(t) => {
                self.modeled.scale(key, 0.0);
                self.active[key] = SourceKind::Sampled;
                self.sampled.strike(key, t, strike);
            }
        }
    }

    fn render(&mut self, key: usize, tables: &AnyTables, damping: f32, out: &mut [f32], knock: &mut [f32]) -> bool {
        match (self.active[key], tables) {
            (SourceKind::Modeled, _) => self.modeled.render_key(key, damping, out, knock),
            (SourceKind::Sampled | SourceKind::Hybrid, AnyTables::Sampled(t)) => self.sampled.render(key, t, damping, out, knock),
            (SourceKind::Sampled | SourceKind::Hybrid, AnyTables::Modeled(_)) => false,
        }
    }

    fn scale(&mut self, key: usize, gain: f32) {
        self.modeled.scale(key, gain);
        self.sampled.scale(key, gain);
    }

    fn reset(&mut self) {
        self.modeled.reset();
        self.sampled.reset();
    }

    fn on_model_change(&mut self) {
        // Clear sampled slots at the fade-out boundary so stale sample indices are never read from a new bank.
        self.sampled.reset();
    }
}
