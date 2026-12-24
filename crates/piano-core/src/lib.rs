// SPDX-License-Identifier: AGPL-3.0-or-later
//! Oscairn Piano's instrument (oscairn/piano#1), apart from any plugin format or operating system.
//!
//! [`Engine`] is what makes it a piano: dampers, pedals, the open strings that answer other notes, the soundboard, the
//! mechanical noises and the voice limit. Where a note's own sound comes from is a [`Source`]: [`Modeled`] computes
//! hammer and strings; a source that plays recordings implements the same trait and keeps the rest.
//!
//! Memory is allocated only by [`Engine::new`] and [`prepare`], never while playing.
#![cfg_attr(not(feature = "std"), no_std)]
extern crate alloc;

mod engine;
mod eq;
mod math;
mod model;
mod modes;
mod sampled;
mod source;
mod strings;

pub use engine::{prepare, prepare_any, prepare_sampled, Engine, Params, Prepared};
pub use model::{Board, BoardMode, Curve, Damper, Hammer, Model, Strings, BOARD_MODES, CURVE_POINTS, PARTIALS};
pub use sampled::{AnySource, AnyTables, SampleBank, SampleRegion, SampleTables, Sampled, SourceKind};
pub use source::{Source, Strike};
pub use strings::{Modeled, StringTables};

/// The keys of the piano, A0 to C8, and the MIDI number of the first.
pub const KEYS: usize = 88;
pub const FIRST_KEY: u8 = 21;
/// The most simultaneous voices across all keys (modeled uses one physical string set per key;
/// sampled and hybrid models allocate up to this many overlapping voices).
pub const MAX_POLYPHONY: usize = 256;
/// The longest run computed at once: pedals, dampers and parameters move at least this often.
pub const CHUNK: usize = 64;
