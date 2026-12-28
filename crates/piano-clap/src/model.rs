// SPDX-License-Identifier: AGPL-3.0-or-later
//! Piano model items (RFC 0052): type `org.oscairn.piano.model`, versions 1 and 2 (docs/models.md).
//!
//! An item is a `<name>.opiano-model` folder holding `model.json`. Files are untrusted: anything unknown, of the wrong
//! type or out of range is refused, never clamped. What a file leaves out is the built-in model's.
use oscairn_piano_core::{
    BoardMode, Curve, KeyBottom, Model, Muffler, Pickup, SampleBank, SampleRegion, SourceKind, Voicing, BOARD_MODES, CURVE_POINTS, FIRST_KEY, KEYS, PARTIALS,
};
use oscairn_sample_io::loader::{HEAD_FRAMES, MAX_LOOP_BODY};
use oscairn_sample_io::pack::{Decoder, Found, Pack, Record};
use oscairn_sample_io::streamer::Frames;
use oscairn_sample_playback::view::{Loop, GUARD_POST, GUARD_PRE, OVERREAD};
use oscairn_sample_playback::SampleView;
use samplepack::waveform::{Waveform, MAX_BYTES as MAX_WAVEFORM_BYTES};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The item type and the documents' format.
pub const FORMAT: &str = "org.oscairn.piano.model";
/// The highest document version this build reads.
pub const VERSION: u32 = 2;
/// The first and last MIDI key a model can have.
const LOWEST: u64 = FIRST_KEY as u64;
const HIGHEST: u64 = LOWEST + KEYS as u64 - 1;
/// Seconds an onset's recording may last: what is left of a blow without its partials is short, a whole note is not.
const MAX_ONSET: f32 = 1.0;
/// The largest document read.
const MAX_BYTES: u64 = 1 << 20;
/// Total decoded PCM threshold (64 MiB) above which long samples stream sustain tails from disk.
/// Hybrid and small banks at or below this threshold stay 100% RAM-resident with zero disk-thread wakeups.
pub const STREAM_THRESHOLD_BYTES: u64 = 64 << 20;
/// Attack head preload duration (~250 ms) for streamed samples.
pub const PRELOAD_SECONDS: f64 = 0.25;
/// Maximum total in-RAM preload buffer bytes per model (128 MiB).
/// For streamed pianos (~250 ms heads), 128 MiB of preload RAM supports multi-GB full-sample pianos.
pub const MAX_PRELOAD_BYTES: u64 = 128 << 20;

/// Controls when samples stay RAM-resident vs stream sustain tails via `oscairn-sample-io`.
#[derive(Clone, Copy, Debug)]
pub struct LoadPolicy {
    /// Total decoded PCM bytes above which eligible samples stream past their attack head.
    pub stream_threshold_bytes: u64,
    /// Attack head duration in seconds for streamed samples.
    pub preload_seconds: f64,
    /// Maximum total in-RAM PCM buffer bytes per model.
    pub max_preload_bytes: u64,
}

impl Default for LoadPolicy {
    fn default() -> Self {
        Self { stream_threshold_bytes: STREAM_THRESHOLD_BYTES, preload_seconds: PRELOAD_SECONDS, max_preload_bytes: MAX_PRELOAD_BYTES }
    }
}

/// A waveform reference in a `"hybrid"` or `"sampled"` model's `notes` section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WaveformRef {
    /// Content-addressed 64-hex waveform ID (`waveform:<hex>`).
    Id([u8; 32], String),
    /// Relative `.owf` file path inside the model item folder.
    Local(String),
}

/// The `notes` section of a `"hybrid"` or `"sampled"` piano model, or the `onset` section of a `"hybrid"` one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotesSpec {
    pub waveform: WaveformRef,
    pub pedal_down: bool,
    pub soft: Option<WaveformRef>,
}

/// A parsed model document before sample loading.
#[derive(Clone, Debug, PartialEq)]
pub struct ParsedModel {
    pub id: String,
    pub source: SourceKind,
    pub model: Model,
    pub notes: Option<NotesSpec>,
}

/// An external audio asset dependency (waveform or sample) for `oscairn.asset-dependencies`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetDep {
    /// e.g. `"waveform:<64 hex>"` or `"sample:<64 hex>"`.
    pub path: String,
    pub sha256: String,
}

/// Resolves content-addressed waveforms and samples through the host (`oscairn.assets/draft-5`).
pub trait SampleResolver {
    fn resolve_waveform(&self, hex_id: &str) -> Option<PathBuf>;
    fn resolve_sample(&self, hex_id: &str, raw_id: &[u8; 32]) -> Result<Option<Found>, String>;
}

/// A no-op resolver for offline parsing or hosts without `oscairn.assets`.
pub struct NoResolver;

impl SampleResolver for NoResolver {
    fn resolve_waveform(&self, _hex_id: &str) -> Option<PathBuf> {
        None
    }
    fn resolve_sample(&self, _hex_id: &str, _raw_id: &[u8; 32]) -> Result<Option<Found>, String> {
        Ok(None)
    }
}

/// An object whose fields are taken one by one, so that what is left over is what no one knows.
struct Fields<'a> {
    path: &'a str,
    map: Map<String, Value>,
}

impl<'a> Fields<'a> {
    fn new(path: &'a str, value: Value) -> Result<Fields<'a>, String> {
        match value {
            Value::Object(map) => Ok(Fields { path, map }),
            _ => Err(format!("{path} is not an object")),
        }
    }
    fn number(&self, name: &str, value: &Value, min: f64, max: f64) -> Result<f64, String> {
        value.as_f64().filter(|v| (min..=max).contains(v)).ok_or_else(|| format!("{}.{name}: {value} is not a number from {min} to {max}", self.path))
    }
    fn f32(&mut self, name: &str, min: f64, max: f64, to: &mut f32) -> Result<(), String> {
        if let Some(v) = self.map.remove(name) {
            *to = self.number(name, &v, min, max)? as f32;
        }
        Ok(())
    }
    fn whole(&mut self, name: &str, min: u64, max: u64) -> Result<Option<u64>, String> {
        let Some(v) = self.map.remove(name) else { return Ok(None) };
        let n = v.as_u64().filter(|n| (min..=max).contains(n));
        n.map(Some).ok_or_else(|| format!("{}.{name}: {v} is not a whole number from {min} to {max}", self.path))
    }
    /// `[[key, value], ...]`.
    fn curve(&mut self, name: &str, min: f64, max: f64, to: &mut Curve) -> Result<(), String> {
        let Some(v) = self.map.remove(name) else { return Ok(()) };
        let points = v.as_array().ok_or_else(|| format!("{}.{name} is not a list of [key, value]", self.path))?;
        let points = points
            .iter()
            .map(|p| match p.as_array().map(Vec::as_slice) {
                Some([key, value]) => Ok((self.number(name, key, 0.0, 127.0)? as f32, self.number(name, value, min, max)? as f32)),
                _ => Err(format!("{}.{name}: {p} is not [key, value]", self.path)),
            })
            .collect::<Result<Vec<_>, String>>()?;
        *to = Curve::new(&points).ok_or_else(|| format!("{}.{name} needs 1 to {CURVE_POINTS} points in rising key order", self.path))?;
        Ok(())
    }
    /// A field of a later version: left in place where the document's does not have it, to be refused as unknown.
    fn since(&mut self, has: bool, name: &str) -> Option<Value> {
        if has {
            self.map.remove(name)
        } else {
            None
        }
    }
    /// The object `name`, empty when left out.
    fn object<'b>(&mut self, name: &'b str) -> Result<Fields<'b>, String> {
        Fields::new(name, self.map.remove(name).unwrap_or_else(|| Value::Object(Map::new())))
    }
    fn done(self) -> Result<(), String> {
        self.map.keys().next().map_or(Ok(()), |k| Err(format!("{}: unknown field \"{k}\"", self.path)))
    }
}

fn parse_hex_id(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    let bytes = s.as_bytes();
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = hex_nibble(bytes[2 * i])?;
        let lo = hex_nibble(bytes[2 * i + 1])?;
        *slot = (hi << 4) | lo;
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn hex_string(id: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in id {
        use std::fmt::Write;
        let _ = write!(s, "{b:02x}");
    }
    s
}

fn parse_waveform_ref(field: &str, value: &Value) -> Result<WaveformRef, String> {
    let s = value.as_str().ok_or_else(|| format!("{field} is not a string"))?;
    if let Some(raw) = parse_hex_id(s) {
        return Ok(WaveformRef::Id(raw, s.to_ascii_lowercase()));
    }
    // Safe relative path to a `.owf` file inside the model folder.
    if s.is_empty()
        || s.len() > 256
        || s.starts_with('/')
        || s.contains('\\')
        || s.chars().any(char::is_control)
        || s.split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..")
        || !s.ends_with(".owf")
    {
        return Err(format!("{field}: {s:?} is neither a 64-hex waveform id nor a relative .owf path"));
    }
    Ok(WaveformRef::Local(s.to_owned()))
}

/// Reads and checks a model item's document: the parsed model (without loading samples yet).
pub fn read_document(path: &Path) -> Result<ParsedModel, String> {
    let said = |e: std::io::Error| format!("the model cannot be read: {e}");
    let mut text = String::new();
    std::fs::File::open(path).map_err(said)?.take(MAX_BYTES + 1).read_to_string(&mut text).map_err(said)?;
    if text.len() as u64 > MAX_BYTES {
        return Err("the model is larger than 1 MiB".into());
    }
    parse_document(&text)
}

/// Reads a model document and (for `"hybrid"` / `"sampled"`) loads its `.owf`/`.osp` samples.
pub fn load(path: &Path, resolver: &dyn SampleResolver) -> Result<(ParsedModel, Option<SampleBank>, Vec<AssetDep>), String> {
    let parsed = read_document(path)?;
    let Some(notes) = &parsed.notes else {
        return Ok((parsed, None, Vec::new()));
    };
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let policy =
        if parsed.source == SourceKind::Onset { LoadPolicy { stream_threshold_bytes: u64::MAX, ..LoadPolicy::default() } } else { LoadPolicy::default() };
    let (bank, deps) = load_samples_with_policy(notes, dir, resolver, policy)?;
    if parsed.source == SourceKind::Onset {
        let long = bank.samples.iter().any(|s| s.frames() as f32 > MAX_ONSET * s.rate());
        if long || bank.regions.iter().any(|r| r.looped) {
            return Err(format!("onset: a recording is looped or longer than {MAX_ONSET} s: it must be the blow alone, without the note's partials"));
        }
    }
    Ok((parsed, Some(bank), deps))
}

/// Reads and checks a modeled document (kept for compatibility with Milestone 1 callers/tests).
pub fn read(path: &Path) -> Result<(String, Model), String> {
    let parsed = read_document(path)?;
    Ok((parsed.id, parsed.model))
}

pub fn parse(text: &str) -> Result<(String, Model), String> {
    let parsed = parse_document(text)?;
    Ok((parsed.id, parsed.model))
}

pub fn parse_document(text: &str) -> Result<ParsedModel, String> {
    let mut doc = Fields::new("model", serde_json::from_str(text).map_err(|e| format!("the model is not JSON: {e}"))?)?;
    if doc.map.remove("format").as_ref().and_then(Value::as_str) != Some(FORMAT) {
        return Err(format!("the format is not {FORMAT}"));
    }
    // What version 1 does not have stays in the document there, and is refused as unknown.
    let second = match doc.map.remove("version").as_ref().and_then(Value::as_u64) {
        Some(1) => false,
        Some(2) => true,
        Some(v) => return Err(format!("model version {v} needs a newer Oscairn Piano: this one reads up to version {VERSION}")),
        None => return Err("the model has no version".into()),
    };
    let mut info = Fields::new("info", doc.map.remove("info").ok_or("the model has no info")?)?;
    let id = info.map.remove("id").and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default();
    if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) {
        return Err("info.id is not 1 to 64 letters, digits, '.', '_' or '-'".into());
    }
    if !info.map.remove("name").as_ref().and_then(Value::as_str).is_some_and(|n| (1..=256).contains(&n.len()) && !n.chars().any(char::is_control)) {
        return Err("info.name is not 1 to 256 bytes of text".into());
    }
    // The library's own fields, which say nothing about the sound.
    for field in ["description", "tags", "color", "revision", "parent", "hash", "origin"] {
        info.map.remove(field);
    }
    info.done()?;
    let mut source = match doc.map.remove("source").as_ref().and_then(Value::as_str) {
        Some("modeled") => SourceKind::Modeled,
        Some("hybrid") => SourceKind::Hybrid,
        Some("sampled") => SourceKind::Sampled,
        _ => return Err("source is not \"modeled\", \"hybrid\" or \"sampled\"".into()),
    };

    let onset = doc.since(second, "onset");
    if onset.is_some() && source != SourceKind::Hybrid {
        return Err("only a hybrid piano may have \"onset\"".into());
    }
    let notes = match (source, doc.map.remove("notes")) {
        (SourceKind::Hybrid, notes) if onset.is_some() => {
            if notes.is_some() {
                return Err("a hybrid piano has \"notes\" or \"onset\", not both: whole notes have their onset already".into());
            }
            let mut o = Fields::new("onset", onset.unwrap_or_default())?;
            let waveform = parse_waveform_ref("onset.waveform", &o.map.remove("waveform").ok_or("onset has no waveform")?)?;
            o.done()?;
            source = SourceKind::Onset;
            Some(NotesSpec { waveform, pedal_down: false, soft: None })
        }
        (SourceKind::Modeled, Some(_)) => return Err("a modeled piano may not have \"notes\"".into()),
        (SourceKind::Modeled, None) => None,
        (_, None) => return Err("a hybrid or sampled piano must have \"notes\"".into()),
        (_, Some(v)) => {
            let mut n = Fields::new("notes", v)?;
            let wf = n.map.remove("waveform").ok_or("notes has no waveform")?;
            let waveform = parse_waveform_ref("notes.waveform", &wf)?;
            let pedal_down = match n.map.remove("pedal").as_ref().and_then(Value::as_str) {
                None | Some("up") => false,
                Some("down") => true,
                Some(other) => return Err(format!("notes.pedal: {other:?} is not \"up\" or \"down\"")),
            };
            let soft = n.map.remove("soft").map(|v| parse_waveform_ref("notes.soft", &v)).transpose()?;
            n.done()?;
            Some(NotesSpec { waveform, pedal_down, soft })
        }
    };

    let mut m = Model::oscairn();
    if second {
        for (name, to) in [("lowKey", &mut m.low_key), ("highKey", &mut m.high_key)] {
            if let Some(key) = doc.whole(name, LOWEST, HIGHEST)? {
                *to = key as u8;
            }
        }
        if m.low_key > m.high_key {
            return Err("model.lowKey is above model.highKey".into());
        }
        if let Some(voicing) = doc.map.remove("voicing") {
            read_voicing(voicing, source, &mut m)?;
        }
    }
    doc.curve("level", -24.0, 24.0, &mut m.level)?;
    let mut tuning = doc.object("tuning")?;
    tuning.curve("stretch", -100.0, 100.0, &mut m.stretch)?;
    tuning.done()?;

    let mut damper = doc.object("damper")?;
    damper.f32("start", 0.0, 1.0, &mut m.damper.start)?;
    damper.f32("end", 0.0, 1.0, &mut m.damper.end)?;
    damper.f32("curve", 0.5, 8.0, &mut m.damper.curve)?;
    if let Some(key) = damper.whole("highestDamped", if second { LOWEST } else { 21 }, HIGHEST)? {
        m.damper.highest = key as u8;
    }
    damper.curve("time", 0.01, 10.0, &mut m.damper.time)?;
    damper.done()?;
    if m.damper.end - m.damper.start < 0.01 {
        return Err("damper.end is not above damper.start".into());
    }

    if source == SourceKind::Sampled {
        for forbidden in ["hammer", "strings", "soundboard", "pickup", "keyBottom"] {
            if doc.map.contains_key(forbidden) {
                return Err(format!("a sampled piano may not have \"{forbidden}\""));
            }
        }
    } else {
        if source == SourceKind::Onset {
            // The recorded blow has its knock in it.
            m.hammer.knock = -60.0;
        }
        let mut hammer = doc.object("hammer")?;
        hammer.curve("mass", 1.0e-4, 0.1, &mut m.hammer.mass)?;
        hammer.curve("stiffness", 1.0e6, 1.0e14, &mut m.hammer.stiffness)?;
        hammer.curve("exponent", 1.5, 5.0, &mut m.hammer.exponent)?;
        hammer.f32("loss", 0.0, 0.9, &mut m.hammer.loss)?;
        hammer.curve("strikePoint", 0.01, 0.5, &mut m.hammer.strike_point)?;
        hammer.f32("knock", -60.0, 24.0, &mut m.hammer.knock)?;
        if let Some(v) = hammer.since(second, "muffler") {
            let mut f = Fields::new("hammer.muffler", v)?;
            let mut muffler = Muffler { stiffness: 0.05, loss: 0.5, width: 2.0 };
            f.f32("stiffness", 0.001, 1.0, &mut muffler.stiffness)?;
            f.f32("loss", 0.0, 0.9, &mut muffler.loss)?;
            f.f32("width", 1.0, 10.0, &mut muffler.width)?;
            f.done()?;
            m.hammer.muffler = Some(muffler);
        }
        hammer.done()?;

        let mut strings = doc.object("strings")?;
        if let Some(n) = strings.whole("partials", 1, PARTIALS as u64)? {
            m.strings.partials = n as usize;
        }
        strings.curve("mass", 1.0e-5, 1.0, &mut m.strings.mass)?;
        strings.curve("inharmonicity", 0.0, 0.1, &mut m.strings.inharmonicity)?;
        strings.curve("decay", 0.05, 120.0, &mut m.strings.decay)?;
        strings.f32("highLoss", 0.0, 10.0, &mut m.strings.high_loss)?;
        strings.curve("detune", 0.0, 50.0, &mut m.strings.detune)?;
        if second {
            strings.f32("phantom", -60.0, 12.0, &mut m.strings.phantom)?;
            let mut duplex = Fields::new("strings.duplex", strings.map.remove("duplex").unwrap_or_else(|| Value::Object(Map::new())))?;
            let d = &mut m.strings.duplex;
            duplex.f32("level", -60.0, 12.0, &mut d.level)?;
            for (name, to) in [("from", &mut d.from), ("to", &mut d.to)] {
                if let Some(key) = duplex.whole(name, LOWEST, HIGHEST)? {
                    *to = key as u8;
                }
            }
            if d.from > d.to {
                return Err("strings.duplex.from is above strings.duplex.to".into());
            }
            duplex.done()?;
        }
        strings.done()?;

        let mut board = doc.object("soundboard")?;
        if let Some(modes) = board.map.remove("modes") {
            let modes =
                modes.as_array().filter(|a| a.len() <= BOARD_MODES).ok_or_else(|| format!("soundboard.modes is not a list of at most {BOARD_MODES}"))?;
            m.board.len = modes.len();
            for (to, mode) in m.board.modes.iter_mut().zip(modes) {
                let mut f = Fields::new("soundboard.modes", mode.clone())?;
                let mut take = |name: &str, min, max| {
                    let v = f.map.remove(name).ok_or_else(|| format!("soundboard.modes: a mode has no {name}"))?;
                    f.number(name, &v, min, max).map(|v| v as f32)
                };
                *to = BoardMode {
                    hz: take("hz", 20.0, 16_000.0)?,
                    decay: take("decay", 0.005, 10.0)?,
                    left: take("left", -4.0, 4.0)?,
                    right: take("right", -4.0, 4.0)?,
                };
                f.done()?;
            }
        }
        if let Some(v) = board.since(second, "mics") {
            let mut mics = Fields::new("soundboard.mics", v)?;
            for (name, to) in ["player", "close", "stage", "room"].into_iter().zip(&mut m.board.mics) {
                let mut mic = mics.object(name)?;
                mic.f32("low", -24.0, 24.0, &mut to.low)?;
                mic.f32("high", -24.0, 24.0, &mut to.high)?;
                mic.done()?;
            }
            mics.done()?;
        }
        board.done()?;

        if let Some(v) = doc.since(second, "pickup") {
            if source == SourceKind::Hybrid {
                return Err("a hybrid piano with notes may not have \"pickup\": its recordings are what the pickup heard".into());
            }
            let mut f = Fields::new("pickup", v)?;
            let mut pickup = Pickup { blend: 1.0, level: 0.0 };
            f.f32("blend", 0.0, 1.0, &mut pickup.blend)?;
            f.f32("level", -24.0, 24.0, &mut pickup.level)?;
            f.done()?;
            m.pickup = Some(pickup);
        }
        if let Some(v) = doc.since(second, "keyBottom") {
            let mut f = Fields::new("keyBottom", v)?;
            let mut bottom = KeyBottom { level: -30.0, hz: 90.0, decay: 0.08 };
            f.f32("level", -60.0, 0.0, &mut bottom.level)?;
            f.f32("hz", 20.0, 2000.0, &mut bottom.hz)?;
            f.f32("decay", 0.005, 1.0, &mut bottom.decay)?;
            f.done()?;
            m.key_bottom = Some(bottom);
        }
    }

    doc.done()?;
    Ok(ParsedModel { id, source, model: m, notes })
}

/// `[{"key": 60, "level": -1.5, ...}, ...]`.
fn read_voicing(value: Value, source: SourceKind, m: &mut Model) -> Result<(), String> {
    let Value::Array(keys) = value else { return Err("voicing is not a list".into()) };
    let mut seen = [false; KEYS];
    for of in keys {
        let mut f = Fields::new("voicing", of)?;
        let key = f.whole("key", m.low_key.into(), m.high_key.into())?.ok_or("voicing: an entry has no key")?;
        let at = (key - LOWEST) as usize;
        if std::mem::replace(&mut seen[at], true) {
            return Err(format!("voicing: key {key} is there twice"));
        }
        // A recording has these in it. A hybrid piano's own strings still ring with it, as long and as stiff as they are.
        let recorded: &[&str] = match source {
            SourceKind::Sampled => &["inharmonicity", "brightness", "decay"],
            SourceKind::Hybrid => &["brightness"],
            SourceKind::Modeled | SourceKind::Onset => &[],
        };
        if let Some(name) = recorded.iter().find(|name| f.map.contains_key(**name)) {
            return Err(format!("voicing.{name} is for modeled strings, not recorded ones"));
        }
        let v: &mut Voicing = &mut m.voicing[at];
        if let Some(b) = f.map.remove("inharmonicity") {
            v.inharmonicity = Some(f.number("inharmonicity", &b, 0.0, 0.1)? as f32);
        }
        f.f32("brightness", -6.0, 6.0, &mut v.brightness)?;
        f.f32("decay", 0.1, 10.0, &mut v.decay)?;
        f.f32("level", -24.0, 24.0, &mut v.level)?;
        f.f32("tuning", -100.0, 100.0, &mut v.tuning)?;
        f.done()?;
    }
    Ok(())
}

/// Scans `.osp` pack files in `dir` (and `dir/samples`) as a local fallback when the host does not resolve a sample.
fn scan_local_packs(dir: &Path) -> HashMap<[u8; 32], Found> {
    let mut found = HashMap::new();
    for folder in [dir.to_path_buf(), dir.join("samples")] {
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        let mut paths: Vec<PathBuf> = entries.filter_map(|e| Some(e.ok()?.path())).filter(|p| p.extension().and_then(|s| s.to_str()) == Some("osp")).collect();
        paths.sort();
        for path in paths {
            if let Ok(pack) = Pack::open(&path) {
                for (id, loc) in pack.samples() {
                    found.entry(id).or_insert(loc);
                }
            }
        }
    }
    found
}

fn read_waveform_bytes(wf_ref: &WaveformRef, dir: &Path, resolver: &dyn SampleResolver) -> Result<(Vec<u8>, Option<[u8; 32]>), String> {
    let (path, expected) = match wf_ref {
        WaveformRef::Id(raw, hex) => {
            let p = resolver.resolve_waveform(hex).unwrap_or_else(|| dir.join(format!("{hex}.owf")));
            (p, Some(*raw))
        }
        WaveformRef::Local(rel) => (dir.join(rel), None),
    };
    let mut bytes = Vec::new();
    std::fs::File::open(&path)
        .map_err(|e| format!("cannot open waveform {}: {e}", path.display()))?
        .take(MAX_WAVEFORM_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("cannot read waveform {}: {e}", path.display()))?;
    Ok((bytes, expected))
}

fn db_to_gain(centi_db: i32) -> f32 {
    10.0f32.powf((centi_db as f32 * 0.01) / 20.0)
}

/// Loads all waveforms and `.osp` samples named by `spec` using the default streaming policy.
pub fn load_samples(spec: &NotesSpec, dir: &Path, resolver: &dyn SampleResolver) -> Result<(SampleBank, Vec<AssetDep>), String> {
    load_samples_with_policy(spec, dir, resolver, LoadPolicy::default())
}

/// Loads all waveforms and `.osp` samples named by `spec` under `policy`.
pub fn load_samples_with_policy(
    spec: &NotesSpec,
    dir: &Path,
    resolver: &dyn SampleResolver,
    policy: LoadPolicy,
) -> Result<(SampleBank, Vec<AssetDep>), String> {
    let mut sample_map: BTreeMap<[u8; 32], usize> = BTreeMap::new();
    let mut sample_ids: Vec<[u8; 32]> = Vec::new();
    let mut deps: Vec<AssetDep> = Vec::new();

    struct RawRegion {
        region: SampleRegion,
        sample_idx: usize,
    }

    let mut parse_layer = |wf_ref: &WaveformRef| -> Result<Vec<RawRegion>, String> {
        let (bytes, expected) = read_waveform_bytes(wf_ref, dir, resolver)?;
        let wf = Waveform::parse(&bytes).map_err(|e| format!("invalid waveform (samplepack status {})", e.code()))?;
        let wf_id = wf.id();
        if let Some(exp) = expected {
            if wf_id != exp {
                return Err("waveform content does not match its id".into());
            }
        }
        let wf_hex = hex_string(&wf_id);
        let wf_path = format!("waveform:{wf_hex}");
        if !deps.iter().any(|d| d.path == wf_path) {
            deps.push(AssetDep { path: wf_path, sha256: wf_hex });
        }

        let mut regions = Vec::with_capacity(wf.banks());
        for i in 0..wf.banks() {
            let Some(bank) = wf.bank(i) else { continue };
            let Some(sid) = wf.samples().get(usize::from(bank.sample)).copied() else {
                return Err("waveform bank references missing sample index".into());
            };
            let idx = match sample_map.get(&sid) {
                Some(&idx) => idx,
                None => {
                    let idx = sample_ids.len();
                    sample_map.insert(sid, idx);
                    sample_ids.push(sid);
                    idx
                }
            };
            regions.push(RawRegion {
                region: SampleRegion {
                    key_lo: bank.key_lo,
                    key_hi: bank.key_hi,
                    vel_lo: bank.vel_lo,
                    vel_hi: bank.vel_hi,
                    root: bank.root,
                    transpose: bank.transpose,
                    tune_cents: bank.tune as f32 * 0.01,
                    gain: db_to_gain(bank.level),
                    pan: (bank.pan as f32 * 1.0e-4).clamp(-1.0, 1.0),
                    start: bank.start,
                    end: bank.end,
                    loop_start: bank.loop_start,
                    loop_end: bank.loop_end,
                    looped: bank.loop_mode != 0,
                    sample: 0,
                },
                sample_idx: idx,
            });
        }
        Ok(regions)
    };

    let raw_regions = parse_layer(&spec.waveform)?;
    let raw_soft = match &spec.soft {
        Some(soft) => parse_layer(soft)?,
        None => Vec::new(),
    };

    let mut local_packs: Option<HashMap<[u8; 32], Found>> = None;
    let mut records: Vec<(Record, String)> = Vec::with_capacity(sample_ids.len());
    let mut total_decoded_bytes: u64 = 0;

    for sid in &sample_ids {
        let hex = hex_string(sid);
        let found = match resolver.resolve_sample(&hex, sid)? {
            Some(f) => f,
            None => {
                let packs = local_packs.get_or_insert_with(|| scan_local_packs(dir));
                packs.remove(sid).ok_or_else(|| format!("sample {hex} is not installed"))?
            }
        };
        let record = found.check().map_err(|e| format!("sample {hex}: {e}"))?;
        let info = record.info();
        total_decoded_bytes = total_decoded_bytes.saturating_add(u64::from(info.frames) * u64::from(info.channels) * 2);
        deps.push(AssetDep { path: format!("sample:{hex}"), sha256: hex.clone() });
        records.push((record, hex));
    }

    let allow_streaming = total_decoded_bytes > policy.stream_threshold_bytes;
    let mut decoder = Decoder::new();
    let mut preload_bytes: u64 = 0;
    type SpanKey = (usize, u32, u32, u32, u32);
    let mut buf_cache: HashMap<SpanKey, Arc<Vec<i16>>> = HashMap::new();
    let mut samples: Vec<SampleView> = Vec::with_capacity(raw_regions.len() + raw_soft.len());

    let mut read_span = |sample_idx: usize, from: u32, count: u32, pre: u32, post: u32| -> Result<Arc<Vec<i16>>, String> {
        let key = (sample_idx, from, count, pre, post);
        if let Some(existing) = buf_cache.get(&key) {
            return Ok(existing.clone());
        }
        let (record, hex) = &records[sample_idx];
        let c = record.info().channels as usize;
        let buf_frames = u64::from(pre) + u64::from(count) + u64::from(post);
        let bytes = buf_frames.saturating_mul(c as u64).saturating_mul(2);
        if preload_bytes.saturating_add(bytes) > policy.max_preload_bytes {
            return Err(format!("the model's preloaded samples need more than {} MiB", policy.max_preload_bytes >> 20));
        }
        let mut buf = vec![0i16; buf_frames as usize * c];
        let dst = &mut buf[pre as usize * c..][..count as usize * c];
        record.read(from, dst, &mut decoder).map_err(|e| format!("sample {hex}: {e}"))?;
        preload_bytes = preload_bytes.saturating_add(bytes);
        let arc = Arc::new(buf);
        buf_cache.insert(key, arc.clone());
        Ok(arc)
    };

    let mut build_layer = |raw_list: Vec<RawRegion>| -> Result<Vec<SampleRegion>, String> {
        let mut out = Vec::with_capacity(raw_list.len());
        for raw in raw_list {
            let (record, hex) = &records[raw.sample_idx];
            let info = record.info();
            let start = raw.region.start;
            let end = if raw.region.end == 0 { info.frames } else { raw.region.end };
            if start >= end || end > info.frames {
                return Err(format!("sample {hex}: region start/end lies outside its sample"));
            }
            let frames = end - start;
            let preload_frames = ((f64::from(info.rate) * policy.preload_seconds).round() as u32).max(HEAD_FRAMES);
            let head = if start == 0 { preload_frames.max(info.window_frames) } else { preload_frames };
            let streams = allow_streaming && matches!(info.block_size, 256 | 512 | 1024) && frames > head;
            let looped =
                raw.region.looped.then_some(Loop { start: raw.region.loop_start, end: raw.region.loop_end }).filter(|l| l.start < l.end && l.end <= frames);

            let view = if !streams || (raw.region.looped && looped.is_none()) {
                let data = read_span(raw.sample_idx, start, frames, GUARD_PRE, GUARD_POST)?;
                let mut v = SampleView::new(data, frames, frames, info.channels as u8, info.rate as f32).map_err(|e| format!("sample {hex}: {e}"))?;
                if let Some(l) = looped {
                    v = v.with_loop(l, None).map_err(|e| format!("sample {hex}: {e}"))?;
                }
                v
            } else {
                let data = read_span(raw.sample_idx, start, head, GUARD_PRE, OVERREAD)?;
                let mut v = SampleView::new(data, frames, head, info.channels as u8, info.rate as f32).map_err(|e| format!("sample {hex}: {e}"))?;
                let make_stream = |stop, looped, tail| Arc::new(Frames { record: record.clone(), start, head, stop, looped, tail });
                match looped {
                    Some(l) if l.end <= head => {
                        v = v.with_loop(l, None).map_err(|e| format!("sample {hex}: {e}"))?;
                    }
                    Some(l) if l.end - l.start <= MAX_LOOP_BODY => {
                        let body = read_span(raw.sample_idx, start + l.start, l.end - l.start, 0, OVERREAD)?;
                        v = v.with_loop(l, Some(body)).map_err(|e| format!("sample {hex}: {e}"))?;
                        if l.start > head {
                            v = v.with_stream(make_stream(l.start, None, false));
                        }
                    }
                    Some(l) => {
                        v = v.with_loop(l, None).map_err(|e| format!("sample {hex}: {e}"))?;
                        v = v.with_stream(make_stream(l.end, Some(l), false));
                    }
                    None => {
                        v = v.with_stream(make_stream(frames, None, true));
                    }
                }
                v
            };

            let view_idx = u16::try_from(samples.len()).map_err(|_| "too many sample regions in model".to_owned())?;
            samples.push(view);
            let mut region = raw.region;
            region.sample = view_idx;
            region.start = 0;
            region.end = frames;
            if let Some(l) = looped {
                region.loop_start = l.start;
                region.loop_end = l.end;
                region.looped = true;
            } else {
                region.loop_start = 0;
                region.loop_end = 0;
                region.looped = false;
            }
            out.push(region);
        }
        Ok(out)
    };

    let regions = build_layer(raw_regions)?;
    let soft_regions = build_layer(raw_soft)?;

    Ok((SampleBank { samples, regions, soft_regions }, deps))
}

#[cfg(test)]
mod tests {
    use super::*;
    use oscairn_piano_core::{Board, Duplex};

    fn document(rest: &str) -> String {
        format!(r#"{{"format": "{FORMAT}", "version": 1, "info": {{"id": "com.example.a", "name": "A"}}, "source": "modeled"{rest}}}"#)
    }

    #[test]
    fn what_a_document_leaves_out_is_the_built_in_models() {
        assert_eq!(parse(&document("")).unwrap(), ("com.example.a".to_owned(), Model::oscairn()));
        let (_, m) = parse(&document(r#", "hammer": {"loss": 0.5, "mass": [[21, 0.01], [108, 0.002]]}"#)).unwrap();
        assert_eq!(m.hammer.loss, 0.5);
        assert!((m.hammer.mass.ratio(108.0) - 0.002).abs() < 1.0e-9);
        assert_eq!(m.strings, Model::oscairn().strings);
    }

    #[test]
    fn every_field_the_documentation_names_is_read() {
        let docs = include_str!("../../../docs/models.md");
        let example = docs.split("```json").nth(1).and_then(|s| s.split("```").next()).expect("docs/models.md has no example");
        let (id, m) = parse(example).unwrap();
        assert_eq!((id.as_str(), m.board.len), ("com.example.piano.small-upright", 2));
        assert_eq!((m.low_key, m.high_key), (21, 108));
        let voiced = Voicing { inharmonicity: Some(0.0003), brightness: -0.5, decay: 1.2, level: 0.8, tuning: -1.5 };
        assert_eq!((m.voicing[45 - 12], m.voicing[46 - 12]), (voiced, Voicing { level: -0.6, ..Voicing::NONE }));
        assert_eq!(m.voicing.iter().filter(|v| **v != Voicing::NONE).count(), 2);
        assert_eq!(m.hammer.muffler, Some(Muffler { stiffness: 0.05, loss: 0.5, width: 2.0 }));
        assert_eq!((m.strings.phantom, m.strings.duplex), (-6.0, Duplex { level: -3.0, from: 72, to: 100 }));
        assert_eq!(m.board.mics, Board::MICS);
        assert_eq!((m.pickup, m.key_bottom), (Some(Pickup { blend: 0.2, level: 0.0 }), Some(KeyBottom { level: -30.0, hz: 90.0, decay: 0.08 })));
    }

    /// The example this format's documentation had when version 1 was all there was.
    #[test]
    fn a_version_1_document_is_what_it_was() {
        let old = include_str!("../../../tests/models/version-1.json");
        let (_, m) = parse(old).unwrap();
        assert_eq!(parse(&old.replace("\"version\": 1", "\"version\": 2")).unwrap().1, m);
        let own = Model::oscairn();
        assert_eq!((m.low_key, m.high_key, m.voicing, m.pickup, m.key_bottom), (21, 108, own.voicing, None, None));
        assert_eq!((m.strings.phantom, m.strings.duplex, m.board.mics, m.hammer.muffler), (0.0, own.strings.duplex, own.board.mics, None));
        assert_eq!((m.hammer.loss, m.hammer.knock, m.strings.partials, m.strings.high_loss, m.damper.highest, m.board.len), (0.3, 2.0, 64, 0.035, 88, 2));
        for field in [
            r#""lowKey": 12"#,
            r#""highKey": 100"#,
            r#""voicing": []"#,
            r#""pickup": {}"#,
            r#""keyBottom": {}"#,
            r#""onset": {"waveform": "a.owf"}"#,
            r#""hammer": {"muffler": {}}"#,
            r#""strings": {"phantom": 0}"#,
            r#""strings": {"duplex": {}}"#,
            r#""soundboard": {"mics": {}}"#,
        ] {
            let e = parse(&document(&format!(", {field}"))).expect_err(field);
            assert!(e.contains("unknown field"), "{field}: {e}");
        }
    }

    #[test]
    fn a_version_2_document_is_checked() {
        let second = |rest: &str| document(rest).replace("\"version\": 1", "\"version\": 2");
        assert_eq!(parse(&second("")).unwrap().1, Model::oscairn());
        let (_, m) = parse(&second(r#", "lowKey": 12, "damper": {"highestDamped": 12}, "voicing": [{"key": 12, "tuning": 3}]"#)).unwrap();
        assert_eq!((m.low_key, m.high_key, m.damper.highest, m.voicing[0].tuning), (12, 108, 12, 3.0));
        let (_, m) = parse(&second(r#", "soundboard": {"mics": {"stage": {"high": -4}}}, "keyBottom": {}, "pickup": {}, "hammer": {"muffler": {}}"#)).unwrap();
        assert_eq!((m.board.mics[2].low, m.board.mics[2].high), (Board::MICS[2].low, -4.0));
        assert!(m.key_bottom.is_some() && m.pickup.is_some() && m.hammer.muffler.is_some());

        let onset = |rest: &str| second(rest).replace("modeled", "hybrid");
        let parsed = parse_document(&onset(r#", "onset": {"waveform": "a.owf"}, "pickup": {}"#)).unwrap();
        assert_eq!((parsed.source, parsed.model.hammer.knock), (SourceKind::Onset, -60.0));
        assert_eq!(parsed.notes.unwrap().waveform, WaveformRef::Local("a.owf".into()));
        let refused = |text: String, reason: &str| {
            let e = parse(&text).expect_err(&text);
            assert!(e.contains(reason), "{e:?} does not say {reason:?}");
        };
        refused(onset(r#", "onset": {"waveform": "a.owf"}, "notes": {"waveform": "b.owf"}"#), "not both");
        refused(onset(r#", "onset": {}"#), "no waveform");
        refused(onset(r#", "onset": {"waveform": "a.owf", "pedal": "up"}"#), "unknown field");
        refused(second(r#", "onset": {"waveform": "a.owf"}"#), "only a hybrid");
        refused(onset(r#", "notes": {"waveform": "a.owf"}, "pickup": {}"#), "may not have \"pickup\"");
        refused(onset(r#", "notes": {"waveform": "a.owf"}, "voicing": [{"key": 60, "brightness": 1}]"#), "for modeled strings");
        let sampled = |rest: &str| second(&format!(r#", "notes": {{"waveform": "a.owf"}}{rest}"#)).replace("modeled", "sampled");
        assert!(parse(&sampled(r#", "voicing": [{"key": 60, "level": 1, "tuning": 1}]"#)).is_ok());
        refused(sampled(r#", "voicing": [{"key": 60, "decay": 1}]"#), "for modeled strings");
        refused(sampled(r#", "keyBottom": {}"#), "may not have \"keyBottom\"");
        for (rest, reason) in [
            (r#", "lowKey": 11"#, "from 12 to 108"),
            (r#", "highKey": 109"#, "from 12 to 108"),
            (r#", "lowKey": 60, "highKey": 59"#, "above"),
            (r#", "voicing": {}"#, "not a list"),
            (r#", "voicing": [{"level": 1}]"#, "no key"),
            (r#", "voicing": [{"key": 20}]"#, "from 21 to 108"),
            (r#", "voicing": [{"key": 60}, {"key": 60}]"#, "twice"),
            (r#", "voicing": [{"key": 60, "decay": 0}]"#, "from 0.1 to 10"),
            (r#", "voicing": [{"key": 60, "color": 0}]"#, "unknown field"),
            (r#", "strings": {"duplex": {"from": 90, "to": 80}}"#, "above"),
            (r#", "pickup": {"blend": 1.5}"#, "from 0 to 1"),
            (r#", "hammer": {"muffler": {"stiffness": 0}}"#, "from 0.001 to 1"),
            (r#", "soundboard": {"mics": {"ceiling": {}}}"#, "unknown field"),
        ] {
            refused(second(rest), reason);
        }
    }

    #[test]
    fn hybrid_and_sampled_documents_parse_and_enforce_backend_fields() {
        let wf = "a".repeat(64);
        let hybrid = format!(
            r#"{{"format": "{FORMAT}", "version": 1, "info": {{"id": "com.example.h", "name": "H"}}, "source": "hybrid", "notes": {{"waveform": "{wf}", "pedal": "up"}}, "strings": {{"partials": 32}}}}"#
        );
        let parsed = parse_document(&hybrid).unwrap();
        assert_eq!(parsed.source, SourceKind::Hybrid);
        assert!(parsed.notes.is_some());
        assert_eq!(parsed.model.strings.partials, 32);

        let sampled = format!(
            r#"{{"format": "{FORMAT}", "version": 1, "info": {{"id": "com.example.s", "name": "S"}}, "source": "sampled", "notes": {{"waveform": "notes.owf"}}}}"#
        );
        let parsed = parse_document(&sampled).unwrap();
        assert_eq!(parsed.source, SourceKind::Sampled);
        assert_eq!(parsed.notes.unwrap().waveform, WaveformRef::Local("notes.owf".into()));
    }

    #[test]
    fn bad_documents_are_refused_with_a_reason() {
        let refused = |text: &str, reason: &str| {
            let e = parse(text).expect_err(text);
            assert!(e.contains(reason), "{e:?} does not say {reason:?}");
        };
        refused("[]", "not an object");
        refused("{", "not JSON");
        refused(&document("").replace(FORMAT, "org.example"), "format");
        refused(&document("").replace("\"version\": 1", "\"version\": 3"), "newer");
        refused(&document("").replace("modeled", "hybrid"), "must have \"notes\"");
        refused(&document("").replace("modeled", "sampled"), "must have \"notes\"");
        refused(&document(r#", "notes": {"waveform": "a.owf"}"#), "may not have \"notes\"");
        refused(&document("").replace("modeled", "tape"), "source");
        refused(&document("").replace("com.example.a", "a b"), "info.id");
        refused(&document("").replace("\"A\"", "\"\""), "info.name");
        refused(&document(r#", "pickup": {}"#), "unknown field");
        refused(&document(r#", "hammer": {"weight": 1}"#), "unknown field");
        refused(&document(r#", "hammer": {"loss": 0.95}"#), "from 0 to 0.9");
        refused(&document(r#", "hammer": {"loss": "a"}"#), "not a number");
        refused(&document(r#", "strings": {"mass": [[60, 0.01], [21, 0.02]]}"#), "rising");
        refused(&document(r#", "strings": {"mass": []}"#), "points");
        refused(&document(r#", "strings": {"mass": [[60]]}"#), "[key, value]");
        refused(&document(r#", "strings": {"partials": 1.5}"#), "whole number");
        refused(&document(r#", "damper": {"start": 0.8, "end": 0.2}"#), "above");
        refused(&document(r#", "soundboard": {"modes": [{"hz": 100, "decay": 0.1, "left": 1}]}"#), "no right");
        // Sampled models refuse modeled-only sections.
        let sampled_with_strings = format!(
            r#"{{"format": "{FORMAT}", "version": 1, "info": {{"id": "com.example.s", "name": "S"}}, "source": "sampled", "notes": {{"waveform": "notes.owf"}}, "strings": {{"partials": 16}}}}"#
        );
        refused(&sampled_with_strings, "may not have \"strings\"");
        // Path traversal in local waveform ref is refused.
        let bad_path = format!(
            r#"{{"format": "{FORMAT}", "version": 1, "info": {{"id": "com.example.s", "name": "S"}}, "source": "sampled", "notes": {{"waveform": "../evil.owf"}}}}"#
        );
        refused(&bad_path, "relative .owf");
    }
}
