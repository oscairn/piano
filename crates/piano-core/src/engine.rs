// SPDX-License-Identifier: AGPL-3.0-or-later
//! The piano around its notes: dampers and pedals, the open strings, the soundboard, the noises of the mechanism and
//! the voice limit.

use crate::eq::{Eq, Settings};
use crate::math::{cos, exp, exp2f, gain, ln, powf, sin};
use crate::model::{Damper, MicWeight, Model, BOARD_MODES, MICS};
use crate::modes::{fold, largest, retune, Lane, State, Sum, Turn, LANES};
use crate::sampled::{AnySource, AnyTables, SampleBank, SampleTables, Sampled, SourceKind};
use crate::source::{Source, Strike};
use crate::stereo::{direct_gains, key_place, Stereo};
use crate::strings::{partial_hz, partial_loss, radiation, Modeled, StringTables};
use crate::{CHUNK, FIRST_KEY, KEYS, MAX_POLYPHONY};
use alloc::boxed::Box;
use alloc::vec;
use core::f64::consts::{LN_10, TAU};
use core::ops::Range;
use oscairn_sample_playback::stream::{OfflineSwitch, Streams};

/// The open strings: eight modes a key, sixteen below the first key that has only eight. They run at half the rate: a
/// string only ever sounds as the other strings move it, quietly, so it needs none of the highest partials.
const LONG_KEYS: usize = 33;
const OPEN_GROUPS: usize = KEYS + LONG_KEYS;
const BOARD_GROUPS: usize = BOARD_MODES / LANES;
/// Where the open strings are heard to the right of the middle: C#4 and up.
const MIDDLE: usize = 49;
/// How strongly the bridge moves another key's strings, a second.
const BRIDGE: f64 = 0.55;
/// The duplex scale: the lengths beyond the bridge of the model's keys that have them, one mode each, tuned to a partial
/// of the key's own: the fourth, then the third and the second as the strings get shorter. No damper reaches them.
const DUPLEX_GROUPS: usize = KEYS.div_ceil(LANES);
const DUPLEX_DECAY: f64 = 1.2;
/// How strongly the bridge moves them, a second.
const DUPLEX: f64 = 4.5;
/// The soundboard's resonances against the sound that leaves it directly.
const BOARD: f32 = 0.5;
/// Lighter soundboard coloration for hybrid models whose recordings already carry a body.
const HYBRID_BOARD: f32 = 0.2;
/// A newton of the hammer's blow at the soundboard.
const KNOCK: f32 = 1.0 / 900.0;
/// Below this (-120 dB) open strings and soundboard are at rest.
const REST: f32 = 1.0e-6;
/// Partials of a sounding string this far (-90 dB) below the whole piano are left out.
const UNHEARD: f32 = 3.0e-5;
/// Seconds: a note ended early, a damper's fall, and parameters on their way.
const FADE: f32 = 0.003;
const DAMPER_FALL: f32 = 0.012;
const GLIDE: f32 = 0.01;
/// Where the mechanism's noise begins.
const SEED: u32 = 0x9e37_79b9;
/// The hammer's speed at velocities 0 and 1, m/s.
const SLOWEST: f32 = 0.28;
const FASTEST: f32 = 5.5;

/// What a closed lid does, in dB: to the board's lowest and highest resonances, and to the high shelf.
const LID_LOW: f32 = 1.5;
const LID_HIGH: f32 = -6.0;
const LID_SHELF: f32 = -8.0;

/// A place to listen from, against the player's: dB for the strings' direct sound and the high shelf; the stereo width;
/// and how much longer the board is heard to ring, which is the room. The model has the board's own weights.
struct Mic {
    direct: f32,
    shelf: f32,
    width: f32,
    tail: f32,
}
/// Player, close, stage, room. Chosen values, not measured ones.
const PLACES: [Mic; MICS] = [
    Mic { direct: 0.0, shelf: 0.0, width: 1.0, tail: 1.0 },
    Mic { direct: 1.0, shelf: 2.0, width: 1.25, tail: 0.8 },
    Mic { direct: -3.0, shelf: -2.0, width: 0.7, tail: 1.5 },
    Mic { direct: -8.0, shelf: -5.0, width: 0.5, tail: 2.5 },
];

/// The parameters, as a player sees them. Ratios are 1 at the model's own value, decibels 0; -60 dB is off.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Params {
    pub level_db: f32,
    /// Notes at once, at most.
    pub polyphony: usize,
    pub fine_tune_cents: f32,
    /// -1 (soft touches louder) to 1 (softer).
    pub velocity_curve: f32,
    /// -1 to 1.
    pub hardness: f32,
    pub strike_point: f32,
    pub knock_db: f32,
    pub detune: f32,
    pub decay: f32,
    pub stretch: f32,
    pub resonance_db: f32,
    pub board_db: f32,
    pub board_decay: f32,
    pub width: f32,
    /// 0 (closed) to 1 (full stick, the model's own).
    pub lid: f32,
    /// Where it is heard from: 0 the player, 1 close, 2 the stage, 3 the room.
    pub mic: usize,
    pub pedal_resonance_db: f32,
    /// Where the pedal half lifts the dampers, against the model's place: -0.5 to 0.5.
    pub half_pedal: f32,
    pub soft_depth: f32,
    pub damper_noise_db: f32,
    pub pedal_noise_db: f32,
    /// -1 (dark) to 1 (bright).
    pub tone: f32,
    pub low_db: f32,
    pub mid_db: f32,
    pub mid_hz: f32,
    pub high_db: f32,
}

impl Default for Params {
    fn default() -> Params {
        Params {
            level_db: 0.0,
            polyphony: MAX_POLYPHONY,
            fine_tune_cents: 0.0,
            velocity_curve: 0.0,
            hardness: 0.0,
            strike_point: 1.0,
            knock_db: 0.0,
            detune: 1.0,
            decay: 1.0,
            stretch: 1.0,
            resonance_db: 0.0,
            board_db: 0.0,
            board_decay: 1.0,
            width: 1.0,
            lid: 1.0,
            mic: 0,
            pedal_resonance_db: 0.0,
            half_pedal: 0.0,
            soft_depth: 1.0,
            damper_noise_db: 0.0,
            pedal_noise_db: 0.0,
            tone: 0.0,
            low_db: 0.0,
            mid_db: 0.0,
            mid_hz: 1000.0,
            high_db: 0.0,
        }
    }
}

/// An open string's modes: their turn in tune over two samples, the angle it is made of, and the bridge's push.
#[derive(Clone, Copy, Default)]
struct Open {
    turn: Turn,
    angle: Lane,
    push: Lane,
}

#[derive(Clone, Copy, Default)]
struct BoardGroup {
    /// Without its loss, which a parameter scales.
    turn: Turn,
    loss: Lane,
    left: Lane,
    right: Lane,
    /// From 0 at the board's lowest resonance to 1 at its highest, in octaves.
    height: Lane,
}

/// A model worked out for a sample rate, off the audio thread.
pub struct Prepared<S: Source> {
    notes: S::Tables,
    open: [Open; OPEN_GROUPS],
    duplex: [Open; DUPLEX_GROUPS],
    board: [BoardGroup; BOARD_GROUPS],
    stretch: [f32; KEYS],
    /// What a damper that lies on the strings takes off a sample.
    damping: [f32; KEYS],
    damper: Damper,
    /// The keys the model has.
    keys: Range<usize>,
    /// Those with a duplex string, and the groups they fill.
    duplex_keys: Range<usize>,
    mics: [MicWeight; MICS],
    knock: f32,
    /// The key bottom's resonance: its turn, and its peak at the fastest blow.
    thump: (f32, f32, f32),
    /// Recorded onsets without their partials, over the modeled strings.
    onset: Option<SampleTables>,
    rate: f32,
    /// Whether sympathetic open-string resonance runs (`true` for modeled and hybrid, `false` for sampled).
    sympathetic: bool,
    /// Soundboard resonance scale (`BOARD` for modeled, `HYBRID_BOARD` for hybrid, `0.0` for sampled).
    board_scale: f32,
}

/// The sums of the pairs of samples that end at `first`, `first + 2`, ..., the first pairing with `carry` if it is at 0.
#[inline]
fn pairs(x: &[f32], carry: f32, first: usize, to: &mut [f32]) {
    for (k, pair) in to.iter_mut().enumerate() {
        let i = first + 2 * k;
        *pair = x[i] + if i == 0 { carry } else { x[i - 1] };
    }
}

/// The open-string groups of a key.
#[inline]
fn open_groups(key: usize) -> Range<usize> {
    if key < LONG_KEYS {
        2 * key..2 * key + 2
    } else {
        key + LONG_KEYS..key + LONG_KEYS + 1
    }
}

#[inline]
fn finite_clamp(value: f32, lo: f32, hi: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(lo, hi)
    } else {
        fallback
    }
}

#[inline]
fn sanitize_rate(rate: f64) -> f64 {
    if rate.is_finite() {
        rate.clamp(8_000.0, 768_000.0)
    } else {
        48_000.0
    }
}

fn prepare_with<S: Source>(model: &Model, rate: f64, notes: S::Tables, sympathetic: bool, board_scale: f32) -> Box<Prepared<S>> {
    let rate = sanitize_rate(rate);
    let dt = 1.0 / rate;
    let keys = model.keys();
    // What the pickups hear has not been through the board.
    let board_scale = board_scale * (1.0 - model.pickup.map_or(0.0, |p| p.blend));
    let half = 2.0 * dt;
    let mut open = [Open::default(); OPEN_GROUPS];
    let mut stretch = [0.0; KEYS];
    let mut damping = [0.0; KEYS];
    for key in 0..KEYS {
        let midi = f32::from(FIRST_KEY) + key as f32;
        stretch[key] = model.cents_of(key) as f32;
        damping[key] = (3.0 * LN_10 * dt / model.damper.time.ratio(midi)) as f32;
        if sympathetic && keys.contains(&key) {
            for (g, group) in open_groups(key).enumerate() {
                for i in 0..LANES {
                    let n = g * LANES + i + 1;
                    let hz = partial_hz(model, key, n);
                    if n > model.strings.partials || hz > 0.21 * rate {
                        continue;
                    }
                    let radius = exp(-partial_loss(model, key, hz) * half);
                    let o = &mut open[group];
                    o.angle[i] = (TAU * hz * half) as f32;
                    o.turn.c[i] = (radius * cos(TAU * hz * half)) as f32;
                    o.turn.s[i] = (radius * sin(TAU * hz * half)) as f32;
                    // The bridge moves with what is heard of it, so what the air does not take was never lost.
                    o.push[i] = (BRIDGE * dt * (0.3 + 0.7 * radiation(hz))) as f32;
                }
            }
        }
    }
    let mut duplex = [Open::default(); DUPLEX_GROUPS];
    let (from, to) =
        (usize::from(model.strings.duplex.from.max(FIRST_KEY) - FIRST_KEY), usize::from(model.strings.duplex.to.saturating_add(1).max(FIRST_KEY) - FIRST_KEY));
    let (from, to) = (from.max(keys.start), to.min(keys.end));
    let duplex_keys = if sympathetic && from < to { from..to } else { 0..0 };
    let level = f64::from(gain(model.strings.duplex.level));
    for key in duplex_keys.clone() {
        let partial = [4, 3, 2][(key - from) * 3 / (to - from)];
        let hz = partial_hz(model, key, partial);
        if hz > 0.42 * rate {
            continue;
        }
        let (d, i) = (&mut duplex[(key - from) / LANES], (key - from) % LANES);
        let (angle, radius) = (TAU * hz * dt, exp(-3.0 * LN_10 * dt / DUPLEX_DECAY));
        d.angle[i] = angle as f32;
        d.turn.c[i] = (radius * cos(angle)) as f32;
        d.turn.s[i] = (radius * sin(angle)) as f32;
        d.push[i] = (level * DUPLEX * dt) as f32;
    }
    let mut board = [BoardGroup::default(); BOARD_GROUPS];
    if board_scale > 0.0 {
        let modes = &model.board.modes[..model.board.len];
        let (lowest, highest) = modes.iter().fold((f32::MAX, 0.0f32), |(l, h), m| (l.min(m.hz), h.max(m.hz)));
        let span = ln(f64::from(highest / lowest)).max(1.0e-6);
        for (n, m) in modes.iter().enumerate() {
            let angle = TAU * f64::from(m.hz) * dt;
            if f64::from(m.hz) > 0.42 * rate {
                continue;
            }
            let (b, i) = (&mut board[n / LANES], n % LANES);
            b.turn.c[i] = cos(angle) as f32;
            b.turn.s[i] = sin(angle) as f32;
            b.loss[i] = (3.0 * LN_10 * dt / f64::from(m.decay)) as f32;
            b.left[i] = m.left;
            b.right[i] = m.right;
            b.height[i] = (ln(f64::from(m.hz / lowest)) / span) as f32;
        }
    }
    let thump = model.key_bottom.map_or((0.0, 0.0, 0.0), |k| {
        let (angle, radius) = (TAU * f64::from(k.hz) * dt, exp(-3.0 * LN_10 * dt / f64::from(k.decay)));
        ((radius * cos(angle)) as f32, (radius * sin(angle)) as f32, gain(k.level))
    });
    Box::new(Prepared {
        notes,
        open,
        duplex,
        board,
        stretch,
        damping,
        damper: model.damper,
        keys,
        duplex_keys,
        mics: model.board.mics,
        knock: gain(model.hammer.knock) * KNOCK,
        thump,
        onset: None,
        rate: rate as f32,
        sympathetic,
        board_scale,
    })
}

pub fn prepare(model: &Model, rate: f64) -> Box<Prepared<Modeled>> {
    let rate = sanitize_rate(rate);
    prepare_with(model, rate, StringTables::new(model, rate), true, BOARD)
}

/// Prepares a `"sampled"` or `"hybrid"` model for [`Engine<Sampled>`].
pub fn prepare_sampled(model: &Model, bank: SampleBank, hybrid: bool, rate: f64) -> Box<Prepared<Sampled>> {
    let rate = sanitize_rate(rate);
    let board_scale = if hybrid { HYBRID_BOARD } else { 0.0 };
    prepare_with(model, rate, SampleTables::new(model, bank, rate), hybrid, board_scale)
}

/// Prepares any model (`"modeled"`, `"hybrid"` with notes or with onsets, or `"sampled"`) for [`Engine<AnySource>`].
pub fn prepare_any(model: &Model, kind: SourceKind, bank: Option<SampleBank>, rate: f64) -> Box<Prepared<AnySource>> {
    let rate = sanitize_rate(rate);
    match kind {
        SourceKind::Modeled => prepare_with(model, rate, AnyTables::Modeled(StringTables::new(model, rate)), true, BOARD),
        SourceKind::Onset => {
            let mut p = prepare_with(model, rate, AnyTables::Modeled(StringTables::new(model, rate)), true, BOARD);
            p.onset = bank.map(|bank| SampleTables::new(model, bank, rate));
            p
        }
        SourceKind::Hybrid => {
            prepare_with(model, rate, AnyTables::Sampled(Box::new(SampleTables::new(model, bank.unwrap_or_default(), rate))), true, HYBRID_BOARD)
        }
        SourceKind::Sampled => prepare_with(model, rate, AnyTables::Sampled(Box::new(SampleTables::new(model, bank.unwrap_or_default(), rate))), false, 0.0),
    }
}

#[derive(Clone, Copy)]
struct VoiceSlot {
    key: u8,
    held: bool,
    /// Caught by the sostenuto pedal.
    caught: bool,
    /// 1 with the damper off the string, falling to 0 as it lands.
    lift: f32,
    /// The voice is a note the host counts, until its end is told.
    active: bool,
    /// Ending early.
    fading: bool,
    volume: f32,
    gain: f32,
    /// The voice's peak in the last run.
    peak: f32,
}

const VOICE_SLOT: VoiceSlot = VoiceSlot { key: 0, held: false, caught: false, lift: 0.0, active: false, fading: false, volume: 1.0, gain: 1.0, peak: 0.0 };

/// The levels that glide.
const LEVEL: usize = 0;
const RESONANCE: usize = 1;
const PEDAL_RESONANCE: usize = 2;
const BOARD_LEVEL: usize = 3;
const WIDTH: usize = 4;
const LOW: usize = 5;
const MID: usize = 6;
const MID_HZ: usize = 7;
const HIGH: usize = 8;
const PEDAL: usize = 9;
/// Lid and microphones: the board's lowest and highest resonances, the direct sound, and the board's longer ring.
const BODY_LOW: usize = 10;
const BODY_HIGH: usize = 11;
const DIRECT: usize = 12;
const TAIL: usize = 13;
const GLIDING: usize = 14;

pub(crate) fn next_random(mut x: u32) -> u32 {
    x ^= x << 13;
    x ^= x >> 17;
    x ^ x << 5
}

/// A piano. `S` is where its notes come from; see [`Source`].
pub struct Engine<S: Source = Modeled> {
    model: Box<Prepared<S>>,
    /// The model to change to, and the one changed from until [`Engine::retired`] takes it.
    next: Option<Box<Prepared<S>>>,
    old: Option<Box<Prepared<S>>>,
    source: S,
    voices: Box<[VoiceSlot]>,
    /// Physical damper lift per key (0..=1), for sympathetic open-string resonance.
    key_lift: [f32; KEYS],
    /// Each key's last run, so that an open string can be driven by every note but its own key's.
    own: Box<[[f32; CHUNK]]>,
    open: [State; OPEN_GROUPS],
    open_turn: [Turn; OPEN_GROUPS],
    /// The groups that sound.
    open_live: [bool; OPEN_GROUPS],
    duplex: [State; DUPLEX_GROUPS],
    duplex_turn: [Turn; DUPLEX_GROUPS],
    duplex_live: bool,
    /// A sample of the bridge and of each key's own sound is left from the last run, for the open strings' next step;
    /// and their last step's sound, low keys and high, to go on from.
    open_odd: bool,
    bridge_carry: f32,
    open_carry: [f32; KEYS],
    open_last: [f32; 2],
    /// The fine tuning and stretch the open strings have.
    tuned: (f32, f32),
    board: [State; BOARD_GROUPS],
    board_live: bool,
    /// The strings' peak at the bridge in the last run.
    loud: f32,
    /// The key bottom's resonance, as a mode: what a blow goes into, and what is heard.
    thump: (f32, f32),
    /// Two slots a key for its onsets, taken in turn, so that a repeated key does not cut the last one short.
    onset: Sampled,
    onset_second: [bool; KEYS],
    eq: Eq,
    stereo: Stereo,
    /// Pedal positions, 0 to 1.
    sustain: f32,
    sostenuto: bool,
    soft: f32,
    /// Noise envelopes: a damper landing, the pedal's action.
    damper_noise: f32,
    pedal_noise: f32,
    noise_low: f32,
    random: u32,
    glide: [f32; GLIDING],
    /// Nothing sounds: the next run starts from the parameters as they are.
    idle: bool,
    /// Something was played or let go since the last run.
    wake: bool,
    /// A model took over from a sounding one: the next run fades in.
    enter: bool,
    limit: usize,
}

impl Prepared<Modeled> {
    /// The memory [`prepare`] allocates.
    pub const BYTES: usize = size_of::<Self>() + StringTables::HEAP;
}

impl Prepared<AnySource> {
    /// Fixed memory [`prepare_any`] allocates, excluding sample PCM buffers.
    pub const BYTES: usize = size_of::<Self>() + StringTables::HEAP;

    /// Sample PCM buffer bytes held by this prepared model.
    pub fn sample_bytes(&self) -> u64 {
        self.notes.sample_bytes() + self.onset.as_ref().map_or(0, |t| t.bank.bytes())
    }
}

impl Engine<Modeled> {
    /// The memory [`Engine::new`] allocates, with the engine itself.
    pub const BYTES: usize = size_of::<Self>() + MAX_POLYPHONY * size_of::<VoiceSlot>() + KEYS * CHUNK * size_of::<f32>() + Modeled::HEAP + Sampled::HEAP;
}

impl Engine<Sampled> {
    /// Attaches a stream ring pool for disk-streamed sample views.
    pub fn set_streams(&mut self, streams: Box<Streams>) {
        self.source.set_streams(streams);
    }

    /// True if any stream ring changed since the last call and the caller should wake its I/O thread.
    #[inline]
    pub fn take_stream_wake(&mut self) -> bool {
        self.source.take_stream_wake()
    }

    /// Returns an offline render switch if a stream pool is attached.
    pub fn offline_switch(&self) -> Option<OfflineSwitch> {
        self.source.offline_switch()
    }

    /// Number of streaming voices that experienced a disk-stream underrun (`late()`).
    pub fn stream_underruns(&self) -> u64 {
        self.source.stream_underruns()
    }

    /// Number of streaming strikes that fell back to their resident attack head because the stream ring pool was full.
    pub fn stream_pool_exhausted(&self) -> u64 {
        self.source.stream_pool_exhausted()
    }

    /// Number of stream rings stolen from quietest/oldest releasing (or sustained) streaming voices.
    pub fn stream_rings_stolen(&self) -> u64 {
        self.source.stream_rings_stolen()
    }
}

impl Engine<AnySource> {
    /// The memory [`Engine::new`] allocates, with the engine itself.
    pub const BYTES: usize = size_of::<Self>() + MAX_POLYPHONY * size_of::<VoiceSlot>() + KEYS * CHUNK * size_of::<f32>() + AnySource::HEAP + Sampled::HEAP;

    /// Attaches a stream ring pool for disk-streamed sample views.
    pub fn set_streams(&mut self, streams: Box<Streams>) {
        self.source.set_streams(streams);
    }

    /// True if any stream ring changed since the last call and the caller should wake its I/O thread.
    #[inline]
    pub fn take_stream_wake(&mut self) -> bool {
        self.source.take_stream_wake()
    }

    /// Returns an offline render switch if a stream pool is attached.
    pub fn offline_switch(&self) -> Option<OfflineSwitch> {
        self.source.offline_switch()
    }

    /// Number of streaming voices that experienced a disk-stream underrun (`late()`).
    pub fn stream_underruns(&self) -> u64 {
        self.source.stream_underruns()
    }

    /// Number of streaming strikes that fell back to their resident attack head because the stream ring pool was full.
    pub fn stream_pool_exhausted(&self) -> u64 {
        self.source.stream_pool_exhausted()
    }

    /// Number of stream rings stolen from quietest/oldest releasing (or sustained) streaming voices.
    pub fn stream_rings_stolen(&self) -> u64 {
        self.source.stream_rings_stolen()
    }
}

impl<S: Source> Engine<S> {
    pub fn new(model: Box<Prepared<S>>) -> Engine<S> {
        let rate = model.rate;
        let mut e = Engine {
            model,
            next: None,
            old: None,
            source: S::new(),
            voices: vec![VOICE_SLOT; MAX_POLYPHONY].into_boxed_slice(),
            key_lift: [0.0; KEYS],
            own: vec![[0.0; CHUNK]; KEYS].into_boxed_slice(),
            open: [State::default(); OPEN_GROUPS],
            open_turn: [Turn::default(); OPEN_GROUPS],
            open_live: [false; OPEN_GROUPS],
            duplex: [State::default(); DUPLEX_GROUPS],
            duplex_turn: [Turn::default(); DUPLEX_GROUPS],
            duplex_live: false,
            open_odd: false,
            bridge_carry: 0.0,
            open_carry: [0.0; KEYS],
            open_last: [0.0; 2],
            tuned: (0.0, 0.0),
            board: [State::default(); BOARD_GROUPS],
            board_live: false,
            loud: 0.0,
            thump: (0.0, 0.0),
            onset: Sampled::new(),
            onset_second: [false; KEYS],
            eq: Eq::new(rate),
            stereo: Stereo::new(rate),
            sustain: 0.0,
            sostenuto: false,
            soft: 0.0,
            damper_noise: 0.0,
            pedal_noise: 0.0,
            noise_low: 0.0,
            random: SEED,
            glide: [0.0; GLIDING],
            idle: true,
            wake: false,
            enter: false,
            limit: MAX_POLYPHONY,
        };
        e.reset();
        e
    }

    /// Everything as [`Engine::new`] left it but the model: silent, pedals up.
    pub fn reset(&mut self) {
        self.source.reset();
        self.voices.fill(VOICE_SLOT);
        self.key_lift = [0.0; KEYS];
        self.open = [State::default(); OPEN_GROUPS];
        self.open_live = [false; OPEN_GROUPS];
        self.duplex = [State::default(); DUPLEX_GROUPS];
        self.duplex_live = false;
        self.open_odd = false;
        self.bridge_carry = 0.0;
        self.open_carry = [0.0; KEYS];
        self.open_last = [0.0; 2];
        self.board = [State::default(); BOARD_GROUPS];
        self.board_live = false;
        self.loud = 0.0;
        self.thump = (0.0, 0.0);
        self.onset.reset();
        self.onset_second = [false; KEYS];
        self.eq = Eq::new(self.model.rate);
        self.stereo.clear();
        self.sustain = 0.0;
        self.sostenuto = false;
        self.soft = 0.0;
        self.damper_noise = 0.0;
        self.pedal_noise = 0.0;
        self.noise_low = 0.0;
        self.random = SEED;
        self.idle = true;
        self.wake = false;
        self.enter = false;
        self.change_model();
    }

    /// Plays `model` from the next run on, after a fade of a run's length if something sounds. Strings already struck
    /// keep the model they were struck with. The model must be prepared for the same sample rate. Frees nothing as
    /// long as no other [`Engine::is_changing`] and the last one replaced was taken with [`Engine::retired`].
    pub fn set_model(&mut self, model: Box<Prepared<S>>) {
        self.next = Some(model);
        if self.idle {
            self.change_model();
        }
    }
    /// A model given to [`Engine::set_model`] still waits for its run.
    pub fn is_changing(&self) -> bool {
        self.next.is_some()
    }
    /// The model no longer used, for another thread to free.
    pub fn retired(&mut self) -> Option<Box<Prepared<S>>> {
        self.old.take()
    }
    fn change_model(&mut self) {
        if let Some(next) = self.next.take() {
            self.source.on_model_change();
            self.old = Some(core::mem::replace(&mut self.model, next));
            if !self.model.sympathetic {
                self.open = [State::default(); OPEN_GROUPS];
                self.open_live = [false; OPEN_GROUPS];
                self.duplex = [State::default(); DUPLEX_GROUPS];
                self.duplex_live = false;
                self.open_odd = false;
                self.bridge_carry = 0.0;
                self.open_carry = [0.0; KEYS];
                self.open_last = [0.0; 2];
            }
            if self.model.board_scale == 0.0 {
                self.board = [State::default(); BOARD_GROUPS];
                self.board_live = false;
            }
            // Its samples are the old model's, as are the strings of keys the new one does not have.
            self.onset.reset();
            for key in (0..KEYS).filter(|key| !self.model.keys.contains(key)) {
                for g in open_groups(key) {
                    (self.open[g], self.open_live[g]) = (State::default(), false);
                }
                self.open_carry[key] = 0.0;
            }
            self.duplex[self.model.duplex_keys.len().div_ceil(LANES)..].fill(State::default());
        }
        self.tuned.0 = f32::NAN; // the open strings are tuned again
    }

    /// Strikes `key` ([`FIRST_KEY`] is 0) with a velocity of 0 to 1. Modeled sources re-strike the key's existing physical
    /// strings; sampled/hybrid sources allocate an independent voice slot up to [`MAX_POLYPHONY`].
    /// Gives up another voice when there are as many as allowed. Returns the voice slot index,
    /// or [`MAX_POLYPHONY`] for a key the model does not have.
    pub fn strike(&mut self, key: usize, velocity: f32, p: &Params) -> usize {
        if !self.model.keys.contains(&key) {
            return MAX_POLYPHONY;
        }
        let velocity = finite_clamp(velocity, 0.0, 1.0, 0.0);
        let velocity_curve = finite_clamp(p.velocity_curve, -1.0, 1.0, 0.0);
        let touch = powf(velocity, exp2f(velocity_curve * 1.2));
        let slot = if !S::polyphonic_keys(&self.model.notes) {
            if !self.voices[key].active || self.voices[key].fading {
                self.keep(p.polyphony.min(self.limit).clamp(1, MAX_POLYPHONY) - 1);
            }
            let v = &mut self.voices[key];
            if v.active {
                // What is left of a fade, or of a volume, becomes the string's own motion.
                self.source.scale(key, v.gain);
                self.onset.scale(key, v.gain);
                self.onset.scale(key + KEYS, v.gain);
            }
            let caught = v.caught;
            *v = VoiceSlot { key: key as u8, held: true, active: true, lift: 1.0, caught, peak: touch, ..VOICE_SLOT };
            key
        } else {
            self.keep(p.polyphony.min(self.limit).clamp(1, MAX_POLYPHONY) - 1);
            let slot = self
                .voices
                .iter()
                .position(|v| !v.active)
                .or_else(|| {
                    self.voices
                        .iter()
                        .enumerate()
                        .filter(|(_, v)| v.fading)
                        .min_by(|(_, a), (_, b)| (a.peak * a.gain).total_cmp(&(b.peak * b.gain)))
                        .map(|(i, _)| i)
                })
                .or_else(|| self.voices.iter().enumerate().min_by(|(_, a), (_, b)| (a.peak * a.gain).total_cmp(&(b.peak * b.gain))).map(|(i, _)| i))
                .unwrap_or(0);
            if self.voices[slot].active {
                self.source.scale(slot, 0.0);
            }
            self.voices[slot] = VoiceSlot { key: key as u8, held: true, active: true, lift: 1.0, caught: false, peak: touch, ..VOICE_SLOT };
            slot
        };
        self.wake = true;
        let soft = self.soft * finite_clamp(p.soft_depth, 0.0, 1.0, 1.0);
        let fine_tune = finite_clamp(p.fine_tune_cents, -100.0, 100.0, 0.0);
        let stretch = finite_clamp(p.stretch, 0.0, 2.0, 1.0);
        let cents = fine_tune + stretch * self.model.stretch[key];
        let speed = SLOWEST * powf(FASTEST / SLOWEST, touch);
        self.thump.0 += self.model.thump.2 * speed / FASTEST;
        let strike = Strike {
            // The soft pedal shifts the action: fewer strings struck, by the felt's softer side.
            speed: speed * (1.0 - 0.25 * soft),
            hardness: exp2f(4.0 * finite_clamp(p.hardness, -1.0, 1.0, 0.0) - 1.6 * soft),
            strike_point: finite_clamp(p.strike_point, 0.5, 2.0, 1.0),
            detune: finite_clamp(p.detune, 0.0, 4.0, 1.0),
            decay: finite_clamp(p.decay, 0.25, 4.0, 1.0),
            tune: exp2f(cents / 1200.0),
            soft,
            touch,
        };
        self.source.strike(slot, key, &self.model.notes, &strike);
        if let Some(onset) = &self.model.onset {
            self.onset.strike(key + if self.onset_second[key] { KEYS } else { 0 }, key, onset, &strike);
            self.onset_second[key] = !self.onset_second[key];
        }
        slot
    }
    /// The key comes up. Its damper falls unless a pedal holds it.
    pub fn release(&mut self, key: usize, p: &Params) {
        if key >= KEYS {
            return;
        }
        self.wake = true;
        let lands = FIRST_KEY + key as u8 <= self.model.damper.highest;
        let pedal = self.pedal_lift(p);
        let mut released_peak = None::<f32>;
        for (slot, v) in self.voices.iter_mut().enumerate() {
            if v.active && usize::from(v.key) == key && core::mem::take(&mut v.held) && !v.caught {
                released_peak = Some(released_peak.map_or(v.peak, |m| m.max(v.peak)));
                if lands && pedal < 1.0 {
                    self.source.on_release(slot);
                }
            }
        }
        if let Some(peak) = released_peak {
            if lands && pedal < 0.5 {
                self.damper_noise += (0.35 + (2.0 * peak).min(0.65)) * gain(p.damper_noise_db);
            }
        }
    }
    /// Releases a specific voice slot.
    pub fn release_voice(&mut self, slot: usize, p: &Params) {
        self.wake = true;
        let Some(v) = self.voices.get_mut(slot) else { return };
        if !core::mem::take(&mut v.held) || v.caught {
            return;
        }
        let key = v.key;
        let peak = v.peak;
        let lands = FIRST_KEY + key <= self.model.damper.highest;
        let pedal = self.pedal_lift(p);
        if lands && pedal < 1.0 {
            self.source.on_release(slot);
        }
        if lands && pedal < 0.5 {
            self.damper_noise += (0.35 + (2.0 * peak).min(0.65)) * gain(p.damper_noise_db);
        }
    }
    /// Ends the key's voice(s) within 3 ms, held or not.
    pub fn choke(&mut self, key: usize) {
        for v in self.voices.iter_mut() {
            if v.active && usize::from(v.key) == key {
                v.fading = true;
                self.wake = true;
            }
        }
    }
    /// Ends a specific voice slot within 3 ms, held or not.
    pub fn choke_voice(&mut self, slot: usize) {
        if let Some(v) = self.voices.get_mut(slot).filter(|v| v.active) {
            v.fading = true;
            self.wake = true;
        }
    }
    /// The voice's volume, 1 for its own.
    pub fn set_volume(&mut self, key: usize, volume: f32) {
        if !volume.is_finite() {
            return;
        }
        let volume = volume.max(0.0);
        for v in self.voices.iter_mut() {
            if v.active && usize::from(v.key) == key {
                v.volume = volume;
            }
        }
    }
    /// Sets a specific voice slot's volume, 1 for its own.
    pub fn set_voice_volume(&mut self, slot: usize, volume: f32) {
        if !volume.is_finite() {
            return;
        }
        if let Some(v) = self.voices.get_mut(slot) {
            v.volume = volume.max(0.0);
        }
    }
    /// The sustain pedal, 0 (up) to 1.
    pub fn set_sustain(&mut self, position: f32, p: &Params) {
        if !position.is_finite() {
            return;
        }
        let position = position.clamp(0.0, 1.0);
        self.pedal_noise += (position - self.sustain).abs() * gain(p.pedal_noise_db);
        self.sustain = position;
        self.wake = true;
    }
    /// The sostenuto pedal, which keeps the dampers of the keys held as it goes down off their strings.
    pub fn set_sostenuto(&mut self, down: bool) {
        if down != self.sostenuto {
            self.sostenuto = down;
            for v in self.voices.iter_mut() {
                v.caught = down && v.held;
            }
        }
    }
    /// The soft pedal, 0 to 1, for the notes struck from now on.
    pub fn set_soft(&mut self, position: f32) {
        if position.is_finite() {
            self.soft = position.clamp(0.0, 1.0);
        }
    }
    pub fn release_all(&mut self, p: &Params) {
        for key in 0..KEYS {
            self.release(key, p);
        }
    }
    pub fn choke_all(&mut self) {
        for v in self.voices.iter_mut() {
            if v.active {
                v.fading = true;
                self.wake = true;
            }
        }
    }

    /// The most voices from now on, whatever the polyphony parameter allows; those past it fade.
    pub fn set_limit(&mut self, limit: usize) {
        self.limit = limit.clamp(1, MAX_POLYPHONY);
        self.keep(self.limit);
    }
    /// The voices that sound, fading ones included, as `(slot, peak)`.
    pub fn voices(&self) -> impl Iterator<Item = (usize, f32)> + '_ {
        self.voices.iter().enumerate().filter(|(_, v)| v.active).map(|(i, v)| (i, v.peak))
    }
    /// Fades voices until at most `most` go on: damped ones first, then those a pedal keeps, then those of held keys;
    /// the quietest of each first.
    fn keep(&mut self, most: usize) {
        let mut playing = self.voices.iter().filter(|v| v.active && !v.fading).count();
        while playing > most {
            let rank = |v: &VoiceSlot| (u8::from(v.lift > 0.0) + u8::from(v.held || v.caught), v.peak);
            let least = self.voices.iter_mut().filter(|v| v.active && !v.fading).min_by(|a, b| {
                let (a, b) = (rank(a), rank(b));
                a.0.cmp(&b.0).then(a.1.total_cmp(&b.1))
            });
            if let Some(v) = least {
                v.fading = true;
                self.wake = true;
            }
            playing -= 1;
        }
    }

    /// Nothing sounds, and nothing will until something is played.
    pub fn is_silent(&self) -> bool {
        self.idle && !self.wake
    }

    fn pedal_lift(&self, p: &Params) -> f32 {
        let d = &self.model.damper;
        let half_pedal = finite_clamp(p.half_pedal, -0.5, 0.5, 0.0);
        ((self.sustain - d.start - half_pedal) / (d.end - d.start)).clamp(0.0, 1.0)
    }

    /// Writes the next samples. `ended` is told each voice that ended, and by which sample.
    pub fn render(&mut self, p: &Params, left: &mut [f32], right: &mut [f32], mut ended: impl FnMut(usize, usize)) {
        let len = left.len().min(right.len());
        left[len..].fill(0.0);
        right[len..].fill(0.0);
        let mut done = 0;
        for (l, r) in left[..len].chunks_mut(CHUNK).zip(right[..len].chunks_mut(CHUNK)) {
            let at = done + l.len();
            done = at;
            self.run(p, l, r, &mut |key| ended(key, at));
        }
    }

    fn run(&mut self, p: &Params, left: &mut [f32], right: &mut [f32], ended: &mut impl FnMut(usize)) {
        let n = left.len();
        if n == 0 {
            return;
        }
        let seconds = n as f32 / self.model.rate;
        let mut to = [0.0; GLIDING];
        to[LEVEL] = gain(p.level_db);
        to[RESONANCE] = gain(p.resonance_db);
        to[PEDAL_RESONANCE] = gain(p.pedal_resonance_db);
        to[BOARD_LEVEL] = gain(p.board_db);
        let place = p.mic.min(MICS - 1);
        let (mic, body, shut) = (&PLACES[place], self.model.mics[place], 1.0 - finite_clamp(p.lid, 0.0, 1.0, 1.0));
        let tone = finite_clamp(p.tone, -1.0, 1.0, 0.0);
        let low_db = finite_clamp(p.low_db, -12.0, 12.0, 0.0);
        let mid_db = finite_clamp(p.mid_db, -12.0, 12.0, 0.0);
        let mid_hz = finite_clamp(p.mid_hz, 200.0, 4000.0, 1000.0);
        let high_db = finite_clamp(p.high_db, -12.0, 12.0, 0.0);
        to[WIDTH] = finite_clamp(p.width, 0.0, 2.0, 1.0) * mic.width;
        to[BODY_LOW] = gain(body.low + LID_LOW * shut);
        to[BODY_HIGH] = gain(body.high + LID_HIGH * shut);
        to[DIRECT] = gain(mic.direct);
        to[TAIL] = mic.tail;
        to[LOW] = low_db - 6.0 * tone;
        to[MID] = mid_db;
        to[MID_HZ] = mid_hz;
        to[HIGH] = high_db + 6.0 * tone + mic.shelf + LID_SHELF * shut;
        to[PEDAL] = self.pedal_lift(p);
        if self.is_silent() {
            self.glide = to;
            left.fill(0.0);
            right.fill(0.0);
            return;
        }
        self.wake = false;
        if core::mem::take(&mut self.idle) {
            self.glide = to;
        }
        let was = self.glide;
        let step = (seconds / GLIDE).min(1.0);
        for (now, to) in self.glide.iter_mut().zip(to) {
            *now += (to - *now) * step;
            // Arrive, so that what is constant costs nothing.
            if (to - *now).abs() < 1.0e-4 * (1.0 + to.abs()) {
                *now = to;
            }
        }
        let pedal = self.glide[PEDAL];

        // The notes, each alone in `own`, then together at the bridge.
        let mut bridge = [0.0; CHUNK];
        let bridge = &mut bridge[..n];
        let mut knock = [0.0; CHUNK];
        let knock = &mut knock[..n];
        // Direct sound accumulates into `left`/`right`, with far-mic ITD routed through `far_l`/`far_r`.
        left.fill(0.0);
        right.fill(0.0);
        let (mut far_l, mut far_r) = ([0.0; CHUNK], [0.0; CHUNK]);
        let (far_l, far_r) = (&mut far_l[..n], &mut far_r[..n]);
        let itd = self.glide[WIDTH].clamp(0.0, 1.0);
        let curve = self.model.damper.curve;
        let undamped_from = usize::from(self.model.damper.highest.saturating_add(1).saturating_sub(FIRST_KEY));
        let pedaled = powf(1.0 - pedal, curve);
        let mut damping = [1.0; KEYS];
        let mut key_held_or_caught = [false; KEYS];
        let mut key_active = [false; KEYS];
        for v in self.voices.iter() {
            if v.active {
                let k = usize::from(v.key);
                key_active[k] = true;
                if v.held || v.caught {
                    key_held_or_caught[k] = true;
                }
            }
        }
        for key in 0..KEYS {
            self.key_lift[key] = if key_held_or_caught[key] || key >= undamped_from { 1.0 } else { (self.key_lift[key] - seconds / DAMPER_FALL).max(0.0) };
            let lies = if self.key_lift[key] <= pedal { pedaled } else { powf(1.0 - self.key_lift[key], curve) };
            self.key_lift[key] = self.key_lift[key].max(pedal);
            damping[key] = (1.0 - self.model.damping[key] * lies).clamp(0.0, 1.0);
            if key_active[key] {
                self.own[key][..n].fill(0.0);
            }
        }

        let mut any = false;
        let mut voice_buf = [0.0; CHUNK];
        for slot in 0..MAX_POLYPHONY {
            let v = &mut self.voices[slot];
            if !v.active {
                continue;
            }
            let key = usize::from(v.key);
            v.lift = if v.held || v.caught || key >= undamped_from { 1.0 } else { (v.lift - seconds / DAMPER_FALL).max(0.0) };
            let lies = if v.lift <= pedal { pedaled } else { powf(1.0 - v.lift, curve) };
            v.lift = v.lift.max(pedal);
            let voice_damping = (1.0 - self.model.damping[key] * lies).clamp(0.0, 1.0);

            let buf = &mut voice_buf[..n];
            buf.fill(0.0);
            let sounds = self.source.render(slot, key, &self.model.notes, voice_damping, self.loud * UNHEARD, buf, knock);
            let from = v.gain;
            v.gain = if v.fading { (from - seconds / FADE).max(0.0) } else { from + (v.volume - from) * (seconds / FADE).min(1.0) };
            let slope = (v.gain - from) / n as f32;
            // Low strings to the left, as the player sits.
            let (l_dir, r_dir, l_far, r_far) = direct_gains(key_place(key), itd);
            if from != 1.0 || slope != 0.0 {
                for (i, x) in buf.iter_mut().enumerate() {
                    *x *= from + slope * (i + 1) as f32;
                }
            }
            for i in 0..n {
                let x = buf[i];
                self.own[key][i] += x;
                bridge[i] += x;
                left[i] += x * l_dir;
                right[i] += x * r_dir;
            }
            if l_far > 0.0 {
                for (f, &x) in far_l.iter_mut().zip(buf.iter()) {
                    *f += x * l_far;
                }
            } else if r_far > 0.0 {
                for (f, &x) in far_r.iter_mut().zip(buf.iter()) {
                    *f += x * r_far;
                }
            }
            v.peak = largest(buf);
            let mut sounds = sounds;
            if let Some(onset) = &self.model.onset {
                buf.fill(0.0);
                for of in [key, key + KEYS] {
                    sounds |= self.onset.render(of, key, onset, voice_damping, 0.0, buf, &mut []);
                }
                for i in 0..n {
                    let x = buf[i] * (from + slope * (i + 1) as f32);
                    left[i] += x * l_dir;
                    right[i] += x * r_dir;
                    far_l[i] += x * l_far;
                    far_r[i] += x * r_far;
                }
            }
            any |= sounds;
            let faded = v.fading && v.gain == 0.0;
            if faded || (!sounds && !v.held) {
                self.source.scale(slot, 0.0);
                if self.model.onset.is_some() {
                    self.onset.scale(key, 0.0);
                    self.onset.scale(key + KEYS, 0.0);
                }
                *v = VoiceSlot { key: v.key, lift: v.lift, caught: v.caught, ..VOICE_SLOT };
                ended(slot);
            }
        }

        self.stereo.apply_itd(far_l, far_r, left, right);
        self.loud = largest(bridge);
        if self.model.sympathetic {
            self.answer(p, &damping, &key_active, pedal, bridge, left, right);
        }
        self.board(p, bridge, knock, left, right, &was);

        let g = self.glide;
        self.eq.run(Settings { low_db: g[LOW], mid_db: g[MID], mid_hz: g[MID_HZ], high_db: g[HIGH] }, left, right);
        // A model waiting to be played: out in this run, in again in the next.
        let (from, to) = (if core::mem::take(&mut self.enter) { 0.0 } else { was[LEVEL] }, if self.next.is_some() { 0.0 } else { g[LEVEL] });
        let slope = (to - from) / n as f32;
        let mut decorr = [0.0; CHUNK];
        let decorr = &mut decorr[..n];
        if g[WIDTH] > 0.0 || self.stereo.decorr_live() {
            for i in 0..n {
                decorr[i] = 0.5 * (left[i] + right[i]);
            }
            self.stereo.decorrelate(decorr);
        }
        for (i, (l, r)) in left.iter_mut().zip(right.iter_mut()).enumerate() {
            let level = from + slope * (i + 1) as f32;
            let mid = 0.5 * (*l + *r);
            let side = (0.5 * (*l - *r) + decorr[i]) * g[WIDTH];
            *l = (mid + side) * level;
            *r = (mid - side) * level;
        }
        if self.next.is_some() {
            self.change_model();
            self.enter = true;
        }
        self.idle = !any
            && !self.open_live.contains(&true)
            && !self.duplex_live
            && !self.board_live
            && !self.stereo.is_live()
            && self.thump == (0.0, 0.0)
            && self.damper_noise + self.pedal_noise == 0.0;
        if self.idle {
            // As a new instrument: what is played next sounds the same however long this one has played.
            self.enter = false;
            self.random = SEED;
            self.eq.clear();
            self.stereo.clear();
            self.open_odd = false;
            self.bridge_carry = 0.0;
            self.open_carry = [0.0; KEYS];
            self.open_last = [0.0; 2];
        }
    }

    /// The open strings and the duplex scale answer the notes at the bridge; what they sound joins it, but never drives
    /// them again.
    #[allow(clippy::too_many_arguments)]
    fn answer(&mut self, p: &Params, damping: &[f32; KEYS], key_active: &[bool; KEYS], pedal: f32, bridge: &mut [f32], left: &mut [f32], right: &mut [f32]) {
        let level = self.glide[RESONANCE] * (1.0 + (self.glide[PEDAL_RESONANCE] - 1.0) * pedal);
        let tuning = (finite_clamp(p.fine_tune_cents, -100.0, 100.0, 0.0), finite_clamp(p.stretch, 0.0, 2.0, 1.0));
        if self.tuned != tuning {
            for key in self.model.keys.clone() {
                let ratio = exp2f((tuning.0 + tuning.1 * self.model.stretch[key]) / 1200.0);
                for g in open_groups(key) {
                    let (o, turn) = (&self.model.open[g], &mut self.open_turn[g]);
                    for i in 0..LANES {
                        (turn.c[i], turn.s[i]) = retune(o.turn.c[i], o.turn.s[i], o.angle[i], ratio);
                    }
                }
                if self.model.duplex_keys.contains(&key) {
                    let at = key - self.model.duplex_keys.start;
                    let (g, i) = (at / LANES, at % LANES);
                    let (o, turn) = (&self.model.duplex[g], &mut self.duplex_turn[g]);
                    (turn.c[i], turn.s[i]) = retune(o.turn.c[i], o.turn.s[i], o.angle[i], ratio);
                }
            }
            self.tuned = tuning;
        }
        let n = bridge.len();
        let driven = bridge.iter().any(|x| *x != 0.0);
        // A step at every second sample, driven by the pair it ends; the first may pair with the last run's last.
        let first = usize::from(!self.open_odd);
        let steps = (n + 1 - first) / 2;
        self.open_odd = (n - first).is_multiple_of(2);
        let mut sum: [[Sum; CHUNK / 2]; 2] = [[[0.0; 4]; CHUNK / 2]; 2];
        let mut heard = [0.0; CHUNK / 2];
        let heard = &mut heard[..steps];
        pairs(bridge, core::mem::replace(&mut self.bridge_carry, bridge[n - 1]), first, heard);
        let mut others = [0.0; CHUNK / 2];
        for key in self.model.keys.clone() {
            let own = &self.own[key][..n];
            let carry = core::mem::replace(&mut self.open_carry[key], if key_active[key] { own[n - 1] } else { 0.0 });
            let drive = if self.key_lift[key] <= 0.0 || !driven {
                None
            } else if key_active[key] {
                let others = &mut others[..steps];
                pairs(own, carry, first, others);
                for (x, all) in others.iter_mut().zip(heard.iter()) {
                    *x = all - *x;
                }
                Some(&*others)
            } else {
                Some(&*heard)
            };
            let damping = damping[key] * damping[key];
            // Two sides are enough to place them.
            let sum = &mut sum[usize::from(key >= MIDDLE)][..steps];
            for g in open_groups(key) {
                let live = self.open_live[g];
                let (state, turn) = (&mut self.open[g], &self.open_turn[g]);
                match drive {
                    Some(drive) => state.answer(turn, damping, &self.model.open[g].push, drive, sum),
                    None if live => state.ring(&turn.scaled(&[damping; LANES]), sum),
                    None => continue,
                }
                if state.peak() < REST {
                    // Pushed as softly as this, it would never get anywhere.
                    *state = State::default();
                    self.open_live[g] = false;
                } else {
                    self.open_live[g] = true;
                }
            }
        }
        let mut shimmer = [[0.0; 4]; CHUNK];
        let shimmer = &mut shimmer[..n];
        if driven || self.duplex_live {
            self.duplex_live = false;
            for (g, state) in self.duplex.iter_mut().enumerate().take(self.model.duplex_keys.len().div_ceil(LANES)) {
                state.answer(&self.duplex_turn[g], 1.0, &self.model.duplex[g].push, bridge, shimmer);
                if state.peak() < REST {
                    *state = State::default();
                } else {
                    self.duplex_live = true;
                }
            }
        }
        if self.open_live.contains(&true) || self.open_last != [0.0; 2] {
            // Back to the full rate, half a step late: each step's sound, and between two the mean.
            let mut k = 0;
            for i in 0..n {
                let mut now = self.open_last;
                if k < steps && i == first + 2 * k {
                    let next = [fold(&sum[0][k]), fold(&sum[1][k])];
                    now = [0.5 * (now[0] + next[0]), 0.5 * (now[1] + next[1])];
                    self.open_last = next;
                    k += 1;
                }
                let (low, high) = (now[0] * level, now[1] * level);
                bridge[i] += low + high;
                left[i] += 1.25 * low + 0.75 * high;
                right[i] += 0.75 * low + 1.25 * high;
            }
        }
        if self.duplex_live {
            for i in 0..n {
                let x = fold(&shimmer[i]) * self.glide[RESONANCE];
                bridge[i] += x;
                left[i] += 0.7 * x;
                right[i] += 1.3 * x;
            }
        }
    }

    /// The soundboard rings with the bridge, the hammers' blows and the mechanism's noises.
    fn board(&mut self, p: &Params, bridge: &mut [f32], knock: &[f32], left: &mut [f32], right: &mut [f32], was: &[f32; GLIDING]) {
        let blow = self.model.knock * gain(p.knock_db);
        for (x, k) in bridge.iter_mut().zip(knock) {
            *x += k * blow;
        }
        // Without a board to ring with it, the mechanism is heard as it is.
        let direct = self.model.board_scale == 0.0;
        if self.thump != (0.0, 0.0) {
            let (c, s, _) = self.model.thump;
            let (mut v, mut w) = self.thump;
            for (i, x) in bridge.iter_mut().enumerate() {
                (v, w) = (c * v - s * w, s * v + c * w);
                *x += w;
                if direct {
                    left[i] += w;
                    right[i] += w;
                }
            }
            self.thump = if v.abs().max(w.abs()) < REST { (0.0, 0.0) } else { (v, w) };
        }
        if self.damper_noise + self.pedal_noise > 0.0 {
            let rate = self.model.rate;
            let (damper_fall, pedal_fall) = ((1.0 - 55.0 / rate).clamp(0.0, 1.0), (1.0 - 14.0 / rate).clamp(0.0, 1.0));
            let color = (TAU as f32 * 900.0 / rate).min(1.0);
            for (i, x) in bridge.iter_mut().enumerate() {
                self.random = next_random(self.random);
                let white = self.random as i32 as f32 * (1.0 / 2_147_483_648.0);
                self.noise_low += (white * (0.030 * self.damper_noise + 0.022 * self.pedal_noise) - self.noise_low) * color;
                self.damper_noise *= damper_fall;
                self.pedal_noise *= pedal_fall;
                *x += self.noise_low;
                if direct {
                    left[i] += self.noise_low;
                    right[i] += self.noise_low;
                }
            }
            if self.damper_noise + self.pedal_noise < 1.0e-5 {
                (self.damper_noise, self.pedal_noise, self.noise_low) = (0.0, 0.0, 0.0);
            }
        }
        if direct || (!self.board_live && bridge.iter().all(|x| *x == 0.0)) {
            return;
        }
        let n = bridge.len();
        let mut sums: [[Sum; CHUNK]; 2] = [[[0.0; 4]; CHUNK]; 2];
        let [to_left, to_right] = &mut sums;
        self.board_live = false;
        let g = self.glide;
        let board_decay = if p.board_decay.is_finite() { p.board_decay.max(0.01) } else { 1.0 };
        let tail = if g[TAIL].is_finite() { g[TAIL].max(0.01) } else { 1.0 };
        for (state, b) in self.board.iter_mut().zip(&self.model.board) {
            let (mut radius, mut push, mut to_l, mut to_r) = ([0.0; LANES], [0.0; LANES], b.left, b.right);
            for i in 0..LANES {
                let weight = g[BODY_LOW] + (g[BODY_HIGH] - g[BODY_LOW]) * b.height[i];
                to_l[i] *= weight;
                to_r[i] *= weight;
                // Past 1 the series below would turn a loss into a gain.
                let x = (b.loss[i] / (board_decay * tail)).min(1.0);
                radius[i] = 1.0 - x + 0.5 * x * x;
                // At its own frequency a mode then rises to the level of what drives it.
                push[i] = 2.0 * x;
            }
            let turn = b.turn.scaled(&radius);
            let mut s = *state;
            for i in 0..n {
                s.step(&turn);
                for j in 0..LANES {
                    s.v[j] += push[j] * bridge[i];
                }
                for j in 0..4 {
                    to_left[i][j] += s.w[j] * to_l[j] + s.w[j + 4] * to_l[j + 4];
                    to_right[i][j] += s.w[j] * to_r[j] + s.w[j + 4] * to_r[j + 4];
                }
            }
            if s.peak() < REST {
                s = State::default();
            } else {
                self.board_live = true;
            }
            *state = s;
        }
        let board_scale = self.model.board_scale;
        let slope = |of: usize| (g[of] - was[of]) / n as f32;
        let (level_slope, direct_slope) = (slope(BOARD_LEVEL), slope(DIRECT));
        for i in 0..n {
            let at = (i + 1) as f32;
            let level = board_scale * (was[BOARD_LEVEL] + level_slope * at);
            let direct = was[DIRECT] + direct_slope * at;
            left[i] = left[i] * direct + fold(&to_left[i]) * level;
            right[i] = right[i] * direct + fold(&to_right[i]) * level;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The duplex scale alone after a note was struck and ended: one second at a time.
    fn shimmer(key: usize, rate: f64, p: &Params) -> Vec<Vec<f32>> {
        let mut model = prepare(&Model::oscairn(), rate);
        model.open = [Open::default(); OPEN_GROUPS];
        let mut e = Engine::new(model);
        let second = |e: &mut Engine, seconds: f64| {
            let n = (seconds * rate) as usize;
            let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
            e.render(p, &mut l, &mut r, |_, _| {});
            r
        };
        e.strike(key, 0.9, p);
        let played = second(&mut e, 0.2);
        e.choke(key);
        second(&mut e, 0.1);
        let mut out = vec![played];
        out.extend((0..5).map(|_| second(&mut e, 1.0)));
        assert!(e.is_silent(), "key {key} at {rate} rings on");
        out
    }
    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|x| x * x).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn the_duplex_scale_rings_on_after_a_treble_note_and_dies_away() {
        let p = Params { board_db: -60.0, ..Params::default() };
        for rate in [22_050.0, 48_000.0, 192_000.0] {
            for key in [57, 59, 64, 69, 74, 79, 84, 89, 96] {
                let out = shimmer(key, rate, &p);
                assert!(out.iter().flatten().all(|x| x.is_finite() && x.abs() < 1.0));
                let (played, ring) = (rms(&out[0]), rms(&out[1][..rate as usize / 10]));
                assert!(ring > 3.0e-3 * played && ring < 0.2 * played, "key {key} at {rate}: {ring} of {played}");
                assert!(rms(&out[2]) < 0.05 * rms(&out[1]), "key {key} at {rate} does not die away");
            }
        }
        // It is resonance: the parameter that turns that off turns this off.
        assert_eq!(rms(&shimmer(79, 48_000.0, &Params { resonance_db: -60.0, ..p })[1]), 0.0);
    }

    #[test]
    fn a_duplex_string_sounds_its_own_pitch() {
        let mut e = Engine::new(prepare(&Model::oscairn(), 48_000.0));
        let p = Params { stretch: 0.0, ..Params::default() };
        e.strike(48, 0.5, &p);
        e.render(&p, &mut [0.0; 64], &mut [0.0; 64], |_, _| {});
        for (key, partial) in [(57, 4), (71, 3), (96, 2)] {
            let turn = &e.duplex_turn[(key - 57) / LANES];
            let i = (key - 57) % LANES;
            let hz = f64::from(turn.s[i].atan2(turn.c[i])) * 48_000.0 / TAU;
            let should = partial_hz(&Model::oscairn(), key, partial);
            assert!((hz / should - 1.0).abs() < 1.0e-4, "key {key}: {hz} Hz, not {should}");
            assert!(turn.c[i].hypot(turn.s[i]) < 1.0);
        }
    }

    #[test]
    fn non_finite_params_and_invalid_rates_never_poison_audio() {
        for rate in [0.0, -48_000.0, f64::NAN, f64::INFINITY] {
            let mut e = Engine::new(prepare(&Model::oscairn(), rate));
            let poison = Params {
                level_db: f32::NAN,
                polyphony: 0,
                fine_tune_cents: f32::NAN,
                velocity_curve: f32::INFINITY,
                hardness: f32::NAN,
                strike_point: f32::NEG_INFINITY,
                knock_db: f32::NAN,
                detune: f32::NAN,
                decay: f32::NAN,
                stretch: f32::NAN,
                resonance_db: f32::NAN,
                board_db: f32::NAN,
                board_decay: f32::NAN,
                width: f32::NAN,
                lid: f32::NAN,
                mic: 99,
                pedal_resonance_db: f32::NAN,
                half_pedal: f32::NAN,
                soft_depth: f32::NAN,
                damper_noise_db: f32::NAN,
                pedal_noise_db: f32::NAN,
                tone: f32::NAN,
                low_db: f32::NAN,
                mid_db: f32::NAN,
                mid_hz: f32::NAN,
                high_db: f32::NAN,
            };
            e.set_sustain(0.5, &poison);
            e.set_soft(0.5);
            e.strike(48, 0.8, &poison);
            let (mut l, mut r) = ([0.0f32; 256], [0.0f32; 256]);
            e.render(&poison, &mut l, &mut r, |_, _| {});
            assert!(l.iter().chain(&r).all(|x| x.is_finite()), "non-finite sample at rate={rate}");

            // Recover cleanly on normal params without persistent NaN in state.
            let normal = Params::default();
            e.strike(48, 0.8, &normal);
            l.fill(0.0);
            r.fill(0.0);
            e.render(&normal, &mut l, &mut r, |_, _| {});
            assert!(l.iter().chain(&r).all(|x| x.is_finite()), "persistent NaN after recovery at rate={rate}");
            assert!(l.iter().chain(&r).any(|x| x.abs() > 1.0e-5), "engine silent after recovery at rate={rate}");
        }
    }
}
