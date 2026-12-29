// SPDX-License-Identifier: AGPL-3.0-or-later
//! Where a note's own sound comes from.

/// How a key was struck, with the parameters that act on a note as it starts.
#[derive(Clone, Copy, Debug)]
pub struct Strike {
    /// The hammer's speed, m/s.
    pub speed: f32,
    /// The felt's stiffness, times the model's.
    pub hardness: f32,
    /// Where the hammer strikes, times the model's.
    pub strike_point: f32,
    /// The unison's detuning, times the model's.
    pub detune: f32,
    /// How long the strings ring, times the model's.
    pub decay: f32,
    /// The pitch, times equal temperament's.
    pub tune: f32,
    /// The soft pedal's shift of the action, 0 to 1.
    pub soft: f32,
    /// Velocity after the velocity curve, 0 to 1.
    pub touch: f32,
}

/// One voice for each key, since a piano has one set of strings for each: a key struck again strikes what still
/// sounds. The engine owns everything else (dampers' positions, pedals, open strings, soundboard, voice limit), so a
/// source of recordings only has to play them, at a decay the engine may change at every call.
///
/// Every method but [`Source::new`] is called on the audio thread: no allocation, lock or file access.
pub trait Source {
    /// What is worked out off the audio thread from a model and the sample rate.
    type Tables;

    fn new() -> Self;
    /// True if this source allows multiple simultaneous voices on the same key (e.g. sampled playback).
    fn polyphonic_keys(_tables: &Self::Tables) -> bool {
        false
    }
    fn strike(&mut self, slot: usize, key: usize, tables: &Self::Tables, strike: &Strike);
    /// Adds the next `out.len()` samples (at most [`crate::CHUNK`]) of `slot` (playing `key`) to `out`, multiplying
    /// what sounds by `damping` every sample (1: undamped), and the force of its hammer, in newtons, to `knock`.
    /// What is quieter than `unheard` need not go on. False once silent.
    #[allow(clippy::too_many_arguments)]
    fn render(&mut self, slot: usize, key: usize, tables: &Self::Tables, damping: f32, unheard: f32, out: &mut [f32], knock: &mut [f32]) -> bool;
    /// Scales what sounds, at once (0 ends it).
    fn scale(&mut self, slot: usize, gain: f32);
    fn reset(&mut self);
    /// Called when a voice's key is released and its damper begins to fall.
    fn on_release(&mut self, _slot: usize) {}
    /// Called at the silent boundary when the engine swaps to a new prepared model.
    fn on_model_change(&mut self) {}
}
