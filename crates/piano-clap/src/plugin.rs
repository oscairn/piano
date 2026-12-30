// SPDX-License-Identifier: AGPL-3.0-or-later
//! The plugin: the host's notes, pedals and parameters to the instrument, and its ended voices back.
use crate::choice::{Choice, Chosen, Item, MODEL_PICKER};
use crate::denormals::Ftz;
use crate::{model, params};
use oscairn_piano_core::{AnySource, Engine, Prepared, FIRST_KEY, KEYS, MAX_POLYPHONY};
use oscairn_plugin::clap_sys::events::CLAP_NOTE_EXPRESSION_VOLUME;
use oscairn_plugin::{Asset, AudioPort, Block, Descriptor, Event, Host, Memory, Note, NotePort, Param, Params, Plugin, Status, VoiceContext, VoiceNote};
use oscairn_sample_io::Streamer;
use oscairn_sample_playback::stream::pool_bytes_for;
use serde_json::{json, Value};
use std::ffi::CStr;
use std::sync::Arc;

const VERSION: &CStr = match CStr::from_bytes_with_nul(concat!(env!("CARGO_PKG_VERSION"), "\0").as_bytes()) {
    Ok(v) => v,
    Err(_) => panic!("the version holds a NUL"),
};

pub struct Piano {
    host: Host,
    choice: Arc<Choice>,
    /// While active.
    engine: Option<Box<Engine<AnySource>>>,
    /// Shared I/O streamer handle, created only when a streaming model is active.
    streamer: Option<Box<Streamer>>,
    /// The host's note of each sounding voice slot.
    notes: [Option<Note>; MAX_POLYPHONY],
}

/// The key a note plays, if a piano can have it.
fn key_of(note: &Note) -> Option<usize> {
    usize::try_from(i32::from(note.key) - i32::from(FIRST_KEY)).ok().filter(|k| *k < KEYS)
}

fn matches(sounding: &Note, asked: &Note) -> bool {
    if asked.id >= 0 && sounding.id >= 0 {
        return sounding.id == asked.id;
    }
    (asked.key < 0 || sounding.key == asked.key) && (asked.channel < 0 || sounding.channel == asked.channel) && (asked.port < 0 || sounding.port == asked.port)
}

impl Piano {
    /// The voice slots whose sounding notes an address names.
    fn named(notes: &[Option<Note>; MAX_POLYPHONY], asked: Note) -> impl Iterator<Item = usize> + '_ {
        notes.iter().enumerate().filter(move |(_, n)| n.is_some_and(|n| matches(&n, &asked))).map(|(slot, _)| slot)
    }
    fn controller(engine: &mut Engine<AnySource>, number: u8, value: u8, p: &oscairn_piano_core::Params) {
        let value = value.min(127);
        let position = f32::from(value) / 127.0;
        match number {
            64 => engine.set_sustain(position, p),
            66 => engine.set_sostenuto(value >= 64),
            67 => engine.set_soft(position),
            120 => {
                engine.set_sustain(0.0, p);
                engine.set_sostenuto(false);
                engine.choke_all();
            }
            121 => {
                engine.set_sustain(0.0, p);
                engine.set_sostenuto(false);
                engine.set_soft(0.0);
            }
            123..=127 => {
                engine.set_sustain(0.0, p);
                engine.set_sostenuto(false);
                engine.release_all(p);
            }
            _ => {}
        }
    }
}

impl Plugin for Piano {
    const DESCRIPTOR: Descriptor = Descriptor {
        id: c"org.oscairn.piano",
        name: c"Oscairn Piano",
        vendor: c"Oscairn",
        version: VERSION,
        description: c"An acoustic piano: hammers, strings and soundboard, modeled",
        url: c"https://github.com/oscairn/piano",
        features: &[c"instrument", c"piano", c"stereo"],
    };
    const PARAMS: &'static [Param] = params::PARAMS;
    const AUDIO_OUTPUTS: &'static [AudioPort] = &[AudioPort::STEREO];
    const NOTE_INPUTS: &'static [NotePort] = &[NotePort::CLAP_AND_MIDI];
    const DECLARES_MEMORY: bool = true;
    const LISTS_ASSETS: bool = true;
    const VOICE_BUDGET: bool = true;
    const HONORS_VOLUME: bool = true;

    fn new(host: Host) -> Piano {
        Piano { host, choice: Choice::current(), engine: None, streamer: None, notes: [None; MAX_POLYPHONY] }
    }
    fn activate(&mut self, rate: f64, _max_frames: u32) {
        self.notes = [None; MAX_POLYPHONY];
        let (tables, streaming) = self.choice.activate(rate);
        let mut engine = Box::new(Engine::new(tables));
        if let Some((streamer, streams)) = streaming {
            engine.set_streams(streams);
            self.streamer = Some(streamer);
        } else {
            self.streamer = None;
        }
        self.engine = Some(engine);
    }
    fn deactivate(&mut self) {
        self.engine = None;
        self.streamer = None;
        self.choice.deactivate();
    }
    fn reset(&mut self) {
        self.notes = [None; MAX_POLYPHONY];
        if let Some(engine) = &mut self.engine {
            engine.reset();
        }
    }

    fn event(&mut self, event: &Event, block: &mut Block) {
        let Some(engine) = self.engine.as_deref_mut() else { return };
        match *event {
            Event::NoteOn { note, velocity } => {
                let Some(key) = key_of(&note) else {
                    block.note_end(note, 0);
                    return;
                };
                let slot = engine.strike(key, velocity as f32, &params::read(block.params()));
                // None for a key the model does not have.
                let Some(place) = self.notes.get_mut(slot) else {
                    block.note_end(note, 0);
                    return;
                };
                if let Some(before) = place.replace(note) {
                    block.note_end(before, 0);
                }
            }
            Event::NoteOff { note, .. } => {
                let p = params::read(block.params());
                Self::named(&self.notes, note).for_each(|slot| engine.release_voice(slot, &p));
            }
            Event::Choke(note) => {
                if note.key < 0 {
                    let p = params::read(block.params());
                    engine.set_sustain(0.0, &p);
                    engine.set_sostenuto(false);
                }
                Self::named(&self.notes, note).for_each(|slot| engine.choke_voice(slot));
            }
            Event::Expression { note, kind: CLAP_NOTE_EXPRESSION_VOLUME, value } => {
                Self::named(&self.notes, note).for_each(|slot| engine.set_voice_volume(slot, value as f32));
            }
            Event::Midi { data: [status, number, value], .. } if status & 0xf0 == 0xb0 => {
                Self::controller(engine, number, value, &params::read(block.params()));
            }
            _ => {}
        }
    }

    fn render(&mut self, block: &mut Block) {
        let _ftz = Ftz::new();
        let Some(engine) = self.engine.as_deref_mut() else { return };
        if self.streamer.is_none() {
            if let Some((streamer, streams)) = self.choice.take_streamer() {
                engine.set_streams(streams);
                self.streamer = Some(streamer);
            }
        }
        if !engine.is_changing() {
            if let Some(model) = self.choice.take() {
                engine.set_model(model);
            }
        }
        let p = params::read(block.params());
        let mut ended = [None; MAX_POLYPHONY];
        if let Some([left, right]) = block.outputs::<2>(0) {
            engine.render(&p, left, right, |slot, at| ended[slot] = Some(at as u32));
        }
        if engine.take_stream_wake() {
            if let Some(streamer) = &self.streamer {
                streamer.wake();
            }
        }
        for (note, at) in self.notes.iter_mut().zip(ended) {
            if let (Some(at), Some(note)) = (at, at.and_then(|_| note.take())) {
                block.note_end(note, at);
            }
        }
        if let Some(old) = engine.retired() {
            self.choice.give_back(old);
            self.host.request_callback();
        }
    }
    fn status(&self, _input_silent: bool) -> Status {
        if self.engine.as_ref().is_none_or(|e| e.is_silent()) {
            Status::Sleep
        } else {
            Status::Continue
        }
    }
    fn on_main_thread(&mut self) {
        self.choice.collect();
    }

    /// Empty for the built-in model, else the chosen item: `{"picker", "type", "id", "sha256"}`.
    fn save(&self, body: &mut Vec<u8>) {
        if let Some(item) = &self.choice.chosen().item {
            body.extend(json!({"picker": MODEL_PICKER, "type": model::FORMAT, "id": item.id, "sha256": item.sha256}).to_string().bytes());
        }
    }
    fn load(&mut self, _version: u32, body: &[u8], _params: &Params) -> Result<(), String> {
        match parse_state_body(body)? {
            None => self.choice.choose(Chosen::oscairn()),
            Some(item) => self.choice.restore(item),
        }
        Ok(())
    }
    fn assets(&self, out: &mut Vec<Asset>) {
        let chosen = self.choice.chosen();
        if let Some(item) = &chosen.item {
            out.push(Asset { library: String::new(), path: format!("{}:{}", model::FORMAT, item.id), sha256: item.sha256.clone(), optional: true });
        }
        for dep in &chosen.deps {
            out.push(Asset { library: String::new(), path: dep.path.clone(), sha256: dep.sha256.clone(), optional: true });
        }
    }
    fn memory(&self, _rate: f64, _max_frames: u32) -> Option<Memory> {
        // The tables twice, for a model changing while it plays, plus the exact stream ring pool when streaming.
        let rings = self.choice.stream_rings();
        let pool = if rings > 0 { pool_bytes_for(rings) } else { 0 };
        let bytes = size_of::<Self>() + Engine::<AnySource>::BYTES + 2 * Prepared::<AnySource>::BYTES + pool;
        Some(Memory { shared_bytes: 0, context_bytes: bytes as u64, asset_bytes: self.choice.sample_bytes() })
    }

    fn set_voice_limits(&mut self, limit: u32, _contexts: &[VoiceContext]) {
        if let Some(engine) = &mut self.engine {
            engine.set_limit(if limit == 0 { MAX_POLYPHONY } else { limit as usize });
        }
    }
    fn active_voices(&self) -> (u32, f64) {
        (self.engine.as_ref().map_or(0, |e| e.voices().count() as u32), 0.0)
    }
    fn voice_notes(&self, out: &mut [VoiceNote]) -> usize {
        let sounding = self.engine.iter().flat_map(|e| e.voices()).filter_map(|(key, peak)| Some((self.notes[key]?, peak)));
        let mut n = 0;
        for (slot, (note, loudness)) in out.iter_mut().zip(sounding) {
            *slot = VoiceNote { note_id: note.id, port_index: note.port, channel: note.channel, key: note.key, voices: 1, loudness };
            n += 1;
        }
        n
    }
}

fn parse_state_body(body: &[u8]) -> Result<Option<Item>, String> {
    const MAX_STATE_BODY: usize = 4096;
    if body.is_empty() {
        return Ok(None);
    }
    if body.len() > MAX_STATE_BODY {
        return Err("the saved model choice is too large".into());
    }
    let v: Value = serde_json::from_slice(body).map_err(|e| format!("the saved model choice is not JSON: {e}"))?;
    let field = |name: &str| {
        v[name].as_str().filter(|s| s.len() <= 64 && !s.chars().any(char::is_control)).ok_or_else(|| format!("the saved model choice has no {name}"))
    };
    if (field("picker")?, field("type")?) != (MODEL_PICKER, model::FORMAT) {
        return Err("the saved model choice is for another picker".into());
    }
    let id = field("id")?;
    if id.is_empty() {
        return Err("the saved model choice has an empty id".into());
    }
    Ok(Some(Item { id: id.to_owned(), sha256: field("sha256")?.to_owned() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_state_body_rejects_empty_id_control_chars_and_oversized_body() {
        assert_eq!(parse_state_body(b""), Ok(None));
        let good = format!(r#"{{"picker":"{MODEL_PICKER}","type":"{}","id":"com.example.a","sha256":"abc"}}"#, model::FORMAT);
        assert_eq!(parse_state_body(good.as_bytes()), Ok(Some(Item { id: "com.example.a".into(), sha256: "abc".into() })));

        let empty_id = format!(r#"{{"picker":"{MODEL_PICKER}","type":"{}","id":"","sha256":"abc"}}"#, model::FORMAT);
        assert!(parse_state_body(empty_id.as_bytes()).is_err());

        let ctrl_id = format!(r#"{{"picker":"{MODEL_PICKER}","type":"{}","id":"bad\nid","sha256":"abc"}}"#, model::FORMAT);
        assert!(parse_state_body(ctrl_id.as_bytes()).is_err());

        let huge = format!("{}{good}", " ".repeat(5000));
        assert!(parse_state_body(huge.as_bytes()).is_err());
    }
}
