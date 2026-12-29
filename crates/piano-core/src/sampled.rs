// SPDX-License-Identifier: AGPL-3.0-or-later
//! Sampled note playback for `"sampled"` and `"hybrid"` piano models, and [`AnySource`] which switches between
//! modeled and sampled backends at runtime without allocating on the audio thread.

use crate::math::{exp, exp2f, gain, powf};
use crate::model::Model;
use crate::source::{Source, Strike};
use crate::strings::{Modeled, StringTables};
use crate::{FIRST_KEY, KEYS, MAX_POLYPHONY};
use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::f64::consts::LN_10;
use oscairn_sample_playback::interp::{Hermite, Interpolator};
use oscairn_sample_playback::reader::{Reader, Window};
use oscairn_sample_playback::simd::Vf;
use oscairn_sample_playback::stream::{OfflineSwitch, Streams, MARGIN};
use oscairn_sample_playback::view::{GUARD_PRE, OVERREAD};
use oscairn_sample_playback::{Heads, SampleView, PIECE};

/// Which backend a model uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Modeled,
    /// Modeled strings, and over each blow the recorded onset less its partials: what the strings do not play.
    Onset,
    Hybrid,
    Sampled,
}

/// The largest playback step allowed by `SampleView`'s guard frames, in source frames per output frame.
const MAX_STEP: f32 = 32.0;
/// Envelope threshold (-110 dB) below which a sampled voice is considered silent.
const SILENT: f32 = 3.0e-6;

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
    /// Total bytes of unique PCM sample buffers held in memory.
    pub fn bytes(&self) -> u64 {
        let mut seen = BTreeSet::new();
        let mut total = 0u64;
        for buf in self.samples.iter().flat_map(SampleView::buffers) {
            if seen.insert(Arc::as_ptr(buf) as usize) {
                total += buf.len() as u64 * 2;
            }
        }
        total
    }

    /// True if any sample view in this bank streams from disk.
    pub fn has_streams(&self) -> bool {
        self.samples.iter().any(SampleView::streams)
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
            *out = gain(model.level_of(key) as f32);
        }
        SampleTables { bank, level, rate: rate as f32 }
    }
}

/// Scratch lane index in [`Sampled::heads`] (4 lanes past `0..MAX_POLYPHONY`).
const SCRATCH: usize = MAX_POLYPHONY;
/// Frames in the RAM-resident scratch window: covers `PIECE` frames at `MAX_STEP` plus Hermite taps.
const RAM_WINDOW_FRAMES: usize = PIECE * (MAX_STEP as usize + 1) + 64;
/// Float count of the RAM-resident scratch window (stereo + SIMD overread).
const RAM_WINDOW_LEN: usize = RAM_WINDOW_FRAMES * 2 + OVERREAD as usize;

struct Slot {
    active: bool,
    fading: bool,
    streaming: bool,
    /// Waiting for a freed stream ring after stealing a victim voice's ring; plays from RAM head until upgraded.
    pending_stream: bool,
    head_truncated: bool,
    damped: bool,
    born: u64,
    sample: u16,
    channels: u8,
    step_f32: f32,
    step_fp: i64,
    start: u32,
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
    reader: Reader,
}

impl Slot {
    fn empty() -> Self {
        Self {
            active: false,
            fading: false,
            streaming: false,
            pending_stream: false,
            head_truncated: false,
            damped: false,
            born: 0,
            sample: 0,
            channels: 1,
            step_f32: 1.0,
            step_fp: 1 << 32,
            start: 0,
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
            reader: Reader::default(),
        }
    }

    fn stop(&mut self, streams: Option<&mut Streams>) {
        if let Some(streams) = streams {
            self.reader.stop(streams);
        }
        self.reader = Reader::default();
        self.streaming = false;
        self.pending_stream = false;
        self.head_truncated = false;
        self.damped = false;
        self.active = false;
    }
}

/// Fills `ram_window` for virtual frames `lo..=hi` from a RAM-resident `SampleView` and returns the base pointer
/// (`base + x * C` addresses virtual frame `x`).
#[inline]
fn fill_ram_window<const C: usize>(data: &[i16], slot: &Slot, lo: i64, hi: i64, ram_window: &mut [f32; RAM_WINDOW_LEN]) -> *const f32 {
    let start = i64::from(slot.start);
    let end = i64::from(slot.end);
    let loop_start = i64::from(slot.loop_start);
    let loop_end = i64::from(slot.loop_end);
    let loop_len = loop_end - loop_start;
    let guard_pre = i64::from(GUARD_PRE);
    let data_frames = (data.len() / C) as i64;
    let mut dst = 0usize;
    for x in lo..=hi {
        let mut fx = x + start;
        if slot.looped && fx >= loop_end {
            fx = loop_start + (fx - loop_start) % loop_len;
        }
        let sample_frame = fx + guard_pre;
        if (!slot.looped && fx >= end) || sample_frame < 0 || sample_frame >= data_frames {
            for ch in 0..C {
                ram_window[dst + ch] = 0.0;
            }
        } else {
            let idx = sample_frame as usize * C;
            for ch in 0..C {
                ram_window[dst + ch] = f32::from(data[idx + ch]);
            }
        }
        dst += C;
    }
    ram_window.as_ptr().wrapping_offset(-(lo as isize) * C as isize)
}

/// Multi-velocity sample playback source for `"sampled"` and `"hybrid"` piano models.
pub struct Sampled {
    slots: Box<[Slot]>,
    streams: Option<Box<Streams>>,
    heads: Box<Heads<{ MAX_POLYPHONY + 4 }>>,
    stream_window: Box<Window>,
    ram_window: Box<[f32; RAM_WINDOW_LEN]>,
    strike_seq: u64,
    stream_underruns: u64,
    stream_pool_exhausted: u64,
    stream_rings_stolen: u64,
}

impl Drop for Sampled {
    fn drop(&mut self) {
        if let Some(streams) = self.streams.as_deref_mut() {
            for slot in self.slots.iter_mut() {
                slot.reader.stop(streams);
            }
        }
    }
}

impl Sampled {
    pub const HEAP: usize =
        MAX_POLYPHONY * size_of::<Slot>() + size_of::<Heads<{ MAX_POLYPHONY + 4 }>>() + size_of::<Window>() + size_of::<[f32; RAM_WINDOW_LEN]>();

    /// Attaches a stream ring pool for disk-streamed sample views.
    pub fn set_streams(&mut self, streams: Box<Streams>) {
        if let Some(old) = self.streams.as_deref_mut() {
            for slot in self.slots.iter_mut() {
                slot.stop(Some(old));
            }
        }
        self.streams = Some(streams);
    }

    /// True if any stream ring changed since the last call and the caller should wake its I/O thread.
    #[inline]
    pub fn take_stream_wake(&mut self) -> bool {
        self.streams.as_deref_mut().is_some_and(Streams::take_wake)
    }

    /// Returns an offline render switch if a stream pool is attached.
    pub fn offline_switch(&self) -> Option<OfflineSwitch> {
        self.streams.as_deref().map(Streams::offline_switch)
    }

    /// Number of streaming voices that experienced a disk-stream underrun (`late()`).
    pub fn stream_underruns(&self) -> u64 {
        self.stream_underruns
    }

    /// Number of streaming strikes that fell back to their resident attack head because the stream ring pool was full
    /// and no ring could be acquired before the head ended.
    pub fn stream_pool_exhausted(&self) -> u64 {
        self.stream_pool_exhausted
    }

    /// Number of stream rings stolen from quietest/oldest releasing (or sustained) streaming voices.
    pub fn stream_rings_stolen(&self) -> u64 {
        self.stream_rings_stolen
    }

    /// Steals a stream ring from the quietest/oldest releasing (damped) streaming voice, or if none is releasing,
    /// from the quietest/oldest sustained streaming voice. Smoothly fades out the victim over ~3 ms so its ring
    /// is released cleanly with zero clicks while the new note plays its preloaded attack head.
    fn steal_stream_ring(&mut self, exclude_slot: usize, rate: f32) -> bool {
        let Some(streams) = self.streams.as_deref() else {
            return false;
        };
        let cap = streams.capacity();
        let in_use = self.slots.iter().enumerate().filter(|&(i, s)| i != exclude_slot && s.active && !s.fading && (s.streaming || s.pending_stream)).count();
        if in_use < cap {
            // At least one ring is already RELEASED (or held by a fading voice about to release it).
            return true;
        }
        let fade_frames = (0.003 * rate).clamp(32.0, 256.0);
        let rank = |s: &Slot| (u8::from(!s.damped), s.gain * s.env * s.fade, s.born);
        let cmp = |a: &Slot, b: &Slot| {
            let (ra, rb) = (rank(a), rank(b));
            ra.0.cmp(&rb.0).then_with(|| ra.1.total_cmp(&rb.1)).then_with(|| ra.2.cmp(&rb.2))
        };
        let victim = self
            .slots
            .iter()
            .enumerate()
            .filter(|&(i, s)| i != exclude_slot && s.active && s.streaming && !s.fading)
            .min_by(|(_, a), (_, b)| cmp(a, b))
            .map(|(i, _)| i);
        if let Some(idx) = victim {
            let v = &mut self.slots[idx];
            v.fading = true;
            v.fade_step = v.fade / fade_frames;
            self.stream_rings_stolen += 1;
            return true;
        }
        // If every active streaming voice is already fading (e.g. a burst > 2*cap notes in one block),
        // steal the queue spot from the quietest/oldest pending_stream voice.
        let pending_victim = self
            .slots
            .iter()
            .enumerate()
            .filter(|&(i, s)| i != exclude_slot && s.active && s.pending_stream && !s.fading)
            .min_by(|(_, a), (_, b)| cmp(a, b))
            .map(|(i, _)| i);
        if let Some(idx) = pending_victim {
            let v = &mut self.slots[idx];
            v.pending_stream = false;
            v.fading = true;
            v.fade_step = v.fade / fade_frames;
            self.stream_rings_stolen += 1;
            return true;
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn render_piece<const C: usize>(
        slot_idx: usize,
        slot: &mut Slot,
        view: &SampleView,
        streams: &mut Option<Box<Streams>>,
        heads: &mut Heads<{ MAX_POLYPHONY + 4 }>,
        stream_window: &mut Window,
        ram_window: &mut [f32; RAM_WINDOW_LEN],
        stream_underruns: &mut u64,
        stream_pool_exhausted: &mut u64,
        damping: f32,
        out: &mut [f32],
    ) {
        let n = out.len();
        if n == 0 || !slot.active {
            return;
        }
        slot.damped = damping < 1.0;
        if !slot.looped && (heads.position(slot_idx) >> 32) >= i64::from(slot.end) {
            slot.stop(streams.as_deref_mut());
            return;
        }
        if slot.streaming && slot.reader.ended() {
            slot.stop(streams.as_deref_mut());
            return;
        }

        heads.copy(SCRATCH, slot_idx);
        let mut bases = [core::ptr::null(); 4];
        bases[1] = heads.idle::<C>(SCRATCH + 1);
        bases[2] = heads.idle::<C>(SCRATCH + 2);
        bases[3] = heads.idle::<C>(SCRATCH + 3);

        // If this voice stole a ring and is playing its preloaded RAM head while waiting for the freed ring,
        // upgrade seamlessly to streaming as soon as a ring becomes FREE (before reaching the head boundary).
        if slot.pending_stream && !slot.fading && (heads.position(SCRATCH) >> 32) < i64::from(slot.end) {
            if let Some(st) = streams.as_deref_mut() {
                // SAFETY: `view` lives in `Prepared::notes` and stays in place until `on_model_change` or `reset`
                // stops and clears all readers.
                if let Some(r) = unsafe { Reader::start(view, st) } {
                    slot.reader = r;
                    slot.streaming = true;
                    slot.pending_stream = false;
                    slot.head_truncated = false;
                    slot.end = view.frames();
                    slot.looped = view.looped().is_some();
                }
            }
        }

        if slot.streaming {
            let Some(st) = streams.as_deref_mut() else {
                slot.stop(None);
                return;
            };
            bases[0] = heads.feed::<Hermite, C>(SCRATCH, &mut slot.reader, st, n, stream_window);
            if slot.reader.late() {
                slot.reader.give_up();
                if !slot.fading {
                    *stream_underruns += 1;
                    slot.fading = true;
                    let fade_frames = (MARGIN as f32 / (2.0 * slot.step_f32.max(1.0))).clamp(16.0, 256.0);
                    slot.fade_step = slot.fade / fade_frames;
                }
            }
        } else {
            let Some(data) = view.buffers().next() else {
                slot.stop(streams.as_deref_mut());
                return;
            };
            let pos = heads.position(SCRATCH);
            if slot.head_truncated && !slot.fading {
                let remaining_out = ((i64::from(slot.end) - (pos >> 32)) as f32 / slot.step_f32.max(0.01)).max(1.0);
                if remaining_out <= 256.0 + n as f32 {
                    if slot.pending_stream {
                        slot.pending_stream = false;
                        *stream_pool_exhausted += 1;
                    }
                    slot.fading = true;
                    slot.fade_step = slot.fade / remaining_out.clamp(16.0, 256.0);
                }
            }
            let last = pos + (n as i64 - 1) * slot.step_fp;
            let lo = (pos >> 32) - Hermite::BEHIND as i64;
            let hi = (last >> 32) + Hermite::AHEAD as i64;
            bases[0] = fill_ram_window::<C>(data, slot, lo, hi, ram_window);
        }

        let mut interp_out = [[Vf::zero(); PIECE]; C];
        // SAFETY: `bases[0]` covers `[lo, hi]` for `n <= PIECE` frames and `Hermite` taps; `bases[1..4]` are idle.
        unsafe {
            heads.fetch::<Hermite, C>(SCRATCH, n, &bases, || Vf::splat(1.0 / 32768.0), &mut interp_out);
        }
        heads.copy(slot_idx, SCRATCH);

        let damp = damping * slot.decay_factor;
        let alpha = slot.lp_alpha;
        let mut lp = slot.lp_state;

        for (i, dst) in out.iter_mut().enumerate() {
            if slot.fading {
                slot.fade -= slot.fade_step;
                if slot.fade <= 0.0 {
                    slot.fade = 0.0;
                    slot.stop(streams.as_deref_mut());
                    break;
                }
            }
            slot.env *= damp;
            if slot.env < SILENT {
                slot.stop(streams.as_deref_mut());
                break;
            }
            let mut s = if C == 2 { 0.5 * (interp_out[0][i].to_array()[0] + interp_out[1][i].to_array()[0]) } else { interp_out[0][i].to_array()[0] };
            if alpha < 1.0 {
                lp += (s - lp) * alpha;
                s = lp;
            }
            *dst += s * slot.gain * slot.env * slot.fade;
        }
        slot.lp_state = lp;
    }

    fn render_slot(&mut self, slot_idx: usize, bank: &SampleBank, damping: f32, out: &mut [f32]) -> bool {
        let slot = &mut self.slots[slot_idx];
        if !slot.active {
            return false;
        }
        let Some(view) = bank.samples.get(usize::from(slot.sample)) else {
            slot.stop(self.streams.as_deref_mut());
            return false;
        };
        let channels = slot.channels;
        for chunk in out.chunks_mut(PIECE) {
            if !slot.active {
                break;
            }
            if channels == 2 {
                Self::render_piece::<2>(
                    slot_idx,
                    slot,
                    view,
                    &mut self.streams,
                    &mut self.heads,
                    &mut self.stream_window,
                    &mut self.ram_window,
                    &mut self.stream_underruns,
                    &mut self.stream_pool_exhausted,
                    damping,
                    chunk,
                );
            } else {
                Self::render_piece::<1>(
                    slot_idx,
                    slot,
                    view,
                    &mut self.streams,
                    &mut self.heads,
                    &mut self.stream_window,
                    &mut self.ram_window,
                    &mut self.stream_underruns,
                    &mut self.stream_pool_exhausted,
                    damping,
                    chunk,
                );
            }
        }
        slot.active
    }
}

impl Source for Sampled {
    type Tables = SampleTables;

    fn new() -> Sampled {
        let slots = (0..MAX_POLYPHONY).map(|_| Slot::empty()).collect::<Vec<_>>().into_boxed_slice();
        Sampled {
            slots,
            streams: None,
            heads: Box::new(Heads::default()),
            stream_window: Box::new(Window::default()),
            ram_window: Box::new([0.0; RAM_WINDOW_LEN]),
            strike_seq: 0,
            stream_underruns: 0,
            stream_pool_exhausted: 0,
            stream_rings_stolen: 0,
        }
    }

    fn polyphonic_keys(_tables: &SampleTables) -> bool {
        true
    }

    fn strike(&mut self, slot_idx: usize, key: usize, tables: &SampleTables, strike: &Strike) {
        self.slots[slot_idx].stop(self.streams.as_deref_mut());

        let midi = FIRST_KEY + key as u8;
        let vel = ((strike.touch * 127.0) + 0.5) as i32;
        let vel = vel.clamp(1, 127) as u8;
        let use_soft_layer = strike.soft >= 0.5 && !tables.bank.soft_regions.is_empty();
        let Some(region) = tables.bank.select(midi, vel, use_soft_layer) else { return };
        let Some(view) = tables.bank.samples.get(usize::from(region.sample)) else { return };

        let semitones = f32::from(midi) - f32::from(region.root) + f32::from(region.transpose) + region.tune_cents * 0.01;
        let pitch = exp2f(semitones / 12.0) * strike.tune;
        let step_f32 = (pitch * view.rate() / tables.rate).clamp(0.01, MAX_STEP);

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

        self.heads.start(slot_idx);
        self.heads.set_step(slot_idx, f64::from(step_f32), 0, true);
        let step_fp = (f64::from(step_f32) * 4_294_967_296.0 + 0.5) as i64;
        self.strike_seq = self.strike_seq.wrapping_add(1);
        let born = self.strike_seq;

        let (streaming, pending_stream, head_truncated, reader, start, end, looped) = if view.streams() {
            let has_pool = self.streams.is_some();
            let reader = self.streams.as_deref_mut().and_then(|streams| {
                // SAFETY: `view` lives in `Prepared::notes` and stays in place until `on_model_change` or `reset`
                // stops and clears all readers.
                unsafe { Reader::start(view, streams) }
            });
            match reader {
                Some(r) => (true, false, false, r, 0, view.frames(), view.looped().is_some()),
                // Pool full: steal the ring from the quietest/oldest releasing (or sustained) streaming voice
                // and play the resident attack head until the freed ring is ready, with `head_truncated` as fallback.
                None => {
                    let head_end = view.looped().map_or(view.head(), |l| view.head().min(l.start));
                    if has_pool && self.steal_stream_ring(slot_idx, tables.rate) {
                        (false, true, true, Reader::default(), 0, head_end, false)
                    } else {
                        if has_pool {
                            self.stream_pool_exhausted += 1;
                        }
                        (false, false, true, Reader::default(), 0, head_end, false)
                    }
                }
            }
        } else {
            let total = view.frames();
            let start = region.start.min(total.saturating_sub(1));
            let end = if region.end == 0 || region.end > total { total } else { region.end };
            let looped = region.looped && region.loop_end > region.loop_start && region.loop_end <= end;
            (false, false, false, Reader::default(), start, end, looped)
        };

        self.slots[slot_idx] = Slot {
            active: true,
            fading: false,
            streaming,
            pending_stream,
            head_truncated,
            damped: false,
            born,
            sample: region.sample,
            channels: view.channels(),
            step_f32,
            step_fp,
            start,
            end,
            loop_start: region.loop_start,
            loop_end: region.loop_end,
            looped,
            gain: level,
            env: 1.0,
            decay_factor,
            fade: 1.0,
            fade_step: 0.0,
            lp_state: 0.0,
            lp_alpha,
            reader,
        };
    }

    fn render(&mut self, slot: usize, _key: usize, tables: &SampleTables, damping: f32, _unheard: f32, out: &mut [f32], _knock: &mut [f32]) -> bool {
        self.render_slot(slot, &tables.bank, damping, out)
    }

    fn scale(&mut self, slot: usize, gain: f32) {
        if gain == 0.0 {
            self.slots[slot].stop(self.streams.as_deref_mut());
            self.slots[slot].env = 0.0;
        } else {
            self.slots[slot].env *= gain;
        }
    }

    fn reset(&mut self) {
        let streams = self.streams.as_deref_mut();
        match streams {
            Some(streams) => {
                for slot in self.slots.iter_mut() {
                    slot.stop(Some(streams));
                }
            }
            None => {
                for slot in self.slots.iter_mut() {
                    slot.stop(None);
                }
            }
        }
    }

    fn on_release(&mut self, slot: usize) {
        if let Some(s) = self.slots.get_mut(slot) {
            s.damped = true;
        }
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
    active: [SourceKind; MAX_POLYPHONY],
}

impl AnySource {
    pub const HEAP: usize = Modeled::HEAP + Sampled::HEAP;

    /// Attaches a stream ring pool for disk-streamed sample views.
    pub fn set_streams(&mut self, streams: Box<Streams>) {
        self.sampled.set_streams(streams);
    }

    /// True if any stream ring changed since the last call and the caller should wake its I/O thread.
    #[inline]
    pub fn take_stream_wake(&mut self) -> bool {
        self.sampled.take_stream_wake()
    }

    /// Returns an offline render switch if a stream pool is attached.
    pub fn offline_switch(&self) -> Option<OfflineSwitch> {
        self.sampled.offline_switch()
    }

    /// Number of streaming voices that experienced a disk-stream underrun (`late()`).
    pub fn stream_underruns(&self) -> u64 {
        self.sampled.stream_underruns()
    }

    /// Number of streaming strikes that fell back to their resident attack head because the stream ring pool was full
    /// and no ring could be acquired before the head ended.
    pub fn stream_pool_exhausted(&self) -> u64 {
        self.sampled.stream_pool_exhausted()
    }

    /// Number of stream rings stolen from quietest/oldest releasing (or sustained) streaming voices.
    pub fn stream_rings_stolen(&self) -> u64 {
        self.sampled.stream_rings_stolen()
    }
}

impl Source for AnySource {
    type Tables = AnyTables;

    fn new() -> AnySource {
        AnySource { modeled: Modeled::new(), sampled: Sampled::new(), active: [SourceKind::Modeled; MAX_POLYPHONY] }
    }

    fn polyphonic_keys(tables: &AnyTables) -> bool {
        matches!(tables, AnyTables::Sampled(_))
    }

    fn strike(&mut self, slot: usize, key: usize, tables: &AnyTables, strike: &Strike) {
        match tables {
            AnyTables::Modeled(t) => {
                self.sampled.scale(slot, 0.0);
                self.active[slot] = SourceKind::Modeled;
                self.modeled.strike(slot, key, t, strike);
            }
            AnyTables::Sampled(t) => {
                self.modeled.scale(slot, 0.0);
                self.active[slot] = SourceKind::Sampled;
                self.sampled.strike(slot, key, t, strike);
            }
        }
    }

    fn render(&mut self, slot: usize, key: usize, tables: &AnyTables, damping: f32, unheard: f32, out: &mut [f32], knock: &mut [f32]) -> bool {
        match (self.active[slot], tables) {
            (SourceKind::Modeled | SourceKind::Onset, _) => self.modeled.render_key(key, damping, unheard, out, knock),
            (SourceKind::Sampled | SourceKind::Hybrid, AnyTables::Sampled(t)) => self.sampled.render(slot, key, t, damping, unheard, out, knock),
            (SourceKind::Sampled | SourceKind::Hybrid, AnyTables::Modeled(_)) => false,
        }
    }

    fn scale(&mut self, slot: usize, gain: f32) {
        self.modeled.scale(slot, gain);
        self.sampled.scale(slot, gain);
    }

    fn reset(&mut self) {
        self.modeled.reset();
        self.sampled.reset();
    }

    fn on_release(&mut self, slot: usize) {
        self.sampled.on_release(slot);
    }

    fn on_model_change(&mut self) {
        // Clear sampled slots at the fade-out boundary so stale sample indices are never read from a new bank.
        self.sampled.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use oscairn_sample_playback::stream::{streams_with_capacity, IoState};
    use oscairn_sample_playback::view::{GUARD_PRE, OVERREAD};

    fn make_streaming_tables(rate: f64, head: u32, total: u32) -> SampleTables {
        let len = (GUARD_PRE + head + OVERREAD) as usize;
        let mut pcm = vec![0i16; len];
        // Smooth 220 Hz sine wave in the head so step discontinuity checks catch any click.
        for f in 0..head as usize {
            let phase = core::f64::consts::TAU * 220.0 * f as f64 / rate;
            pcm[GUARD_PRE as usize + f] = (crate::math::sin(phase) * 16_000.0) as i16;
        }
        let dummy_src: oscairn_sample_playback::stream::Source = Arc::new(0u32);
        let view = SampleView::new(Arc::new(pcm), total, head, 1, rate as f32).unwrap().with_stream(dummy_src);
        let region = SampleRegion {
            key_lo: 0,
            key_hi: 127,
            vel_lo: 1,
            vel_hi: 127,
            root: 60,
            transpose: 0,
            tune_cents: 0.0,
            gain: 1.0,
            pan: 0.0,
            start: 0,
            end: total,
            loop_start: 0,
            loop_end: 0,
            looped: false,
            sample: 0,
        };
        let bank = SampleBank { samples: vec![view], regions: vec![region], soft_regions: Vec::new() };
        SampleTables::new(&Model::oscairn(), bank, rate)
    }

    fn default_strike(touch: f32) -> Strike {
        Strike { speed: 2.0, hardness: 1.0, strike_point: 1.0, detune: 1.0, decay: 1.0, tune: 1.0, soft: 0.0, touch }
    }

    #[test]
    fn ring_stealing_prefers_quietest_oldest_releasing_then_sustained() {
        let rate = 48_000.0;
        let tables = make_streaming_tables(rate, 4096, 16384);
        let (streams, mut io) = streams_with_capacity(4, None);
        let mut sampled = Sampled::new();
        sampled.set_streams(Box::new(streams));

        // Fill all 4 rings: slots 0 & 3 sustained (vel 0.8), slot 1 damped (vel 0.8), slot 2 damped (vel 0.3).
        sampled.strike(0, 48, &tables, &default_strike(0.8));
        sampled.strike(1, 48, &tables, &default_strike(0.8));
        sampled.strike(2, 48, &tables, &default_strike(0.3));
        sampled.strike(3, 48, &tables, &default_strike(0.8));
        sampled.on_release(1);
        sampled.on_release(2);
        for k in 0..4 {
            let _ = io.poll(k);
        }

        // Render 4 blocks of 64 frames; slots 1 & 2 are damped.
        let mut buf = [0.0f32; 64];
        for _ in 0..4 {
            sampled.render(0, 48, &tables, 1.0, 0.0, &mut buf, &mut []);
            sampled.render(1, 48, &tables, 0.998, 0.0, &mut buf, &mut []);
            sampled.render(2, 48, &tables, 0.998, 0.0, &mut buf, &mut []);
            sampled.render(3, 48, &tables, 1.0, 0.0, &mut buf, &mut []);
        }

        // 5th voice must steal from slot 2 (quietest damped voice), not 0, 1, or 3.
        sampled.strike(4, 48, &tables, &default_strike(0.8));
        assert_eq!(sampled.stream_rings_stolen(), 1);
        assert!(sampled.slots[2].fading, "quietest damped voice (slot 2) must be stolen first");
        assert!(!sampled.slots[0].fading && !sampled.slots[1].fading && !sampled.slots[3].fading);
        assert!(sampled.slots[4].pending_stream);

        // Render 4 blocks (256 frames > 144-frame 3 ms fade) so slot 2 fades smoothly to 0 and releases its ring.
        let mut max_step = 0.0f32;
        let mut prev = 0.0f32;
        for blk in 0..4 {
            buf.fill(0.0);
            sampled.render(2, 48, &tables, 0.998, 0.0, &mut buf, &mut []);
            for (i, &s) in buf.iter().enumerate() {
                if blk > 0 || i > 0 {
                    max_step = max_step.max((s - prev).abs());
                }
                prev = s;
            }
            sampled.render(4, 48, &tables, 1.0, 0.0, &mut buf, &mut []);
        }
        assert!(!sampled.slots[2].active, "stolen victim must finish its smooth fade and stop");
        assert!(max_step < 0.05, "stolen victim fade-out clicked: max_step={max_step}");

        // I/O thread polls RELEASED -> FREE.
        for k in 0..4 {
            let _ = io.poll(k);
        }
        // Next render upgrades slot 4 seamlessly to streaming!
        buf.fill(0.0);
        sampled.render(4, 48, &tables, 1.0, 0.0, &mut buf, &mut []);
        assert!(sampled.slots[4].streaming && !sampled.slots[4].pending_stream && !sampled.slots[4].head_truncated);
        assert_eq!(sampled.stream_pool_exhausted(), 0);

        // 6th voice must steal from slot 1 (the remaining damped voice), not sustained slots 0, 3, 4.
        sampled.strike(5, 48, &tables, &default_strike(0.8));
        assert_eq!(sampled.stream_rings_stolen(), 2);
        assert!(sampled.slots[1].fading, "remaining damped voice (slot 1) must be stolen before sustained voices");
        assert!(!sampled.slots[0].fading && !sampled.slots[3].fading && !sampled.slots[4].fading);
        for _ in 0..4 {
            sampled.render(1, 48, &tables, 0.998, 0.0, &mut buf, &mut []);
            sampled.render(5, 48, &tables, 1.0, 0.0, &mut buf, &mut []);
        }
        for k in 0..4 {
            let _ = io.poll(k);
        }
        sampled.render(5, 48, &tables, 1.0, 0.0, &mut buf, &mut []);
        assert!(sampled.slots[5].streaming);

        // Now all 4 active streaming voices (0, 3, 4, 5) are sustained at vel 0.8.
        // 7th voice must steal from slot 0 (oldest sustained voice, smallest `born`).
        sampled.strike(6, 48, &tables, &default_strike(0.8));
        assert_eq!(sampled.stream_rings_stolen(), 3);
        assert!(sampled.slots[0].fading, "oldest sustained voice (slot 0) must be stolen when none are damped");
        assert!(!sampled.slots[3].fading && !sampled.slots[4].fading && !sampled.slots[5].fading);
    }

    #[test]
    fn head_truncated_fallback_fades_cleanly_if_no_ring_becomes_free() {
        let rate = 48_000.0;
        let head = 2048u32;
        let tables = make_streaming_tables(rate, head, 16384);
        let (streams, mut io) = streams_with_capacity(2, None);
        let mut sampled = Sampled::new();
        sampled.set_streams(Box::new(streams));

        sampled.strike(0, 48, &tables, &default_strike(0.8));
        sampled.strike(1, 48, &tables, &default_strike(0.8));
        for k in 0..2 {
            assert!(matches!(io.poll(k), IoState::Started));
        }

        // Strike 3rd voice; steals from slot 0, but we intentionally DO NOT poll `io` so no ring ever becomes FREE.
        sampled.strike(2, 48, &tables, &default_strike(0.8));
        assert!(sampled.slots[2].pending_stream);

        let mut buf = [0.0f32; 64];
        let mut max_step = 0.0f32;
        let mut prev = 0.0f32;
        for blk in 0..40 {
            buf.fill(0.0);
            sampled.render(2, 48, &tables, 1.0, 0.0, &mut buf, &mut []);
            for (i, &s) in buf.iter().enumerate() {
                assert!(s.is_finite());
                if blk > 0 || i > 0 {
                    max_step = max_step.max((s - prev).abs());
                }
                prev = s;
            }
        }
        assert!(!sampled.slots[2].active, "head_truncated fallback must smoothly end the voice before head end");
        assert_eq!(sampled.stream_pool_exhausted(), 1);
        assert!(max_step < 0.05, "head_truncated fallback clicked: max_step={max_step}");
    }
}
