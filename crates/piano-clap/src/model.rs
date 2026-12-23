// SPDX-License-Identifier: AGPL-3.0-or-later
//! Piano model items (RFC 0052): type `org.oscairn.piano.model`, version 1 (docs/models.md).
//!
//! An item is a `<name>.opiano-model` folder holding `model.json`. Files are untrusted: anything unknown, of the wrong
//! type or out of range is refused, never clamped. What a file leaves out is the built-in model's.
use oscairn_piano_core::{BoardMode, Curve, Model, BOARD_MODES, CURVE_POINTS, PARTIALS};
use serde_json::{Map, Value};
use std::io::Read;
use std::path::Path;

/// The item type and the documents' format.
pub const FORMAT: &str = "org.oscairn.piano.model";
/// The highest document version this build reads.
pub const VERSION: u32 = 1;
/// The largest document read.
const MAX_BYTES: u64 = 1 << 20;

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
    /// The object `name`, empty when left out.
    fn object<'b>(&mut self, name: &'b str) -> Result<Fields<'b>, String> {
        Fields::new(name, self.map.remove(name).unwrap_or_else(|| Value::Object(Map::new())))
    }
    fn done(self) -> Result<(), String> {
        self.map.keys().next().map_or(Ok(()), |k| Err(format!("{}: unknown field \"{k}\"", self.path)))
    }
}

/// Reads and checks a model item's document: the `info.id` it has and the model.
pub fn read(path: &Path) -> Result<(String, Model), String> {
    let said = |e: std::io::Error| format!("the model cannot be read: {e}");
    let mut text = String::new();
    std::fs::File::open(path).map_err(said)?.take(MAX_BYTES + 1).read_to_string(&mut text).map_err(said)?;
    if text.len() as u64 > MAX_BYTES {
        return Err("the model is larger than 1 MiB".into());
    }
    parse(&text)
}

pub fn parse(text: &str) -> Result<(String, Model), String> {
    let mut doc = Fields::new("model", serde_json::from_str(text).map_err(|e| format!("the model is not JSON: {e}"))?)?;
    if doc.map.remove("format").as_ref().and_then(Value::as_str) != Some(FORMAT) {
        return Err(format!("the format is not {FORMAT}"));
    }
    match doc.map.remove("version").as_ref().and_then(Value::as_u64) {
        Some(1) => {}
        Some(v) => return Err(format!("model version {v} needs a newer Oscairn Piano: this one reads version {VERSION}")),
        None => return Err("the model has no version".into()),
    }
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
    match doc.map.remove("source").as_ref().and_then(Value::as_str) {
        Some("modeled") => {}
        Some(s @ ("hybrid" | "sampled")) => return Err(format!("a {s} piano needs a newer Oscairn Piano: this one plays modeled pianos")),
        _ => return Err("source is not \"modeled\", \"hybrid\" or \"sampled\"".into()),
    }

    let mut m = Model::oscairn();
    doc.curve("level", -24.0, 24.0, &mut m.level)?;
    let mut tuning = doc.object("tuning")?;
    tuning.curve("stretch", -100.0, 100.0, &mut m.stretch)?;
    tuning.done()?;

    let mut damper = doc.object("damper")?;
    damper.f32("start", 0.0, 1.0, &mut m.damper.start)?;
    damper.f32("end", 0.0, 1.0, &mut m.damper.end)?;
    damper.f32("curve", 0.5, 8.0, &mut m.damper.curve)?;
    if let Some(key) = damper.whole("highestDamped", 21, 108)? {
        m.damper.highest = key as u8;
    }
    damper.curve("time", 0.01, 10.0, &mut m.damper.time)?;
    damper.done()?;
    if m.damper.end - m.damper.start < 0.01 {
        return Err("damper.end is not above damper.start".into());
    }

    let mut hammer = doc.object("hammer")?;
    hammer.curve("mass", 1.0e-4, 0.1, &mut m.hammer.mass)?;
    hammer.curve("stiffness", 1.0e6, 1.0e14, &mut m.hammer.stiffness)?;
    hammer.curve("exponent", 1.5, 5.0, &mut m.hammer.exponent)?;
    hammer.f32("loss", 0.0, 0.9, &mut m.hammer.loss)?;
    hammer.curve("strikePoint", 0.01, 0.5, &mut m.hammer.strike_point)?;
    hammer.f32("knock", -60.0, 24.0, &mut m.hammer.knock)?;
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
    strings.done()?;

    let mut board = doc.object("soundboard")?;
    if let Some(modes) = board.map.remove("modes") {
        let modes = modes.as_array().filter(|a| a.len() <= BOARD_MODES).ok_or_else(|| format!("soundboard.modes is not a list of at most {BOARD_MODES}"))?;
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
    board.done()?;
    doc.done()?;
    Ok((id, m))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        refused(&document("").replace("\"version\": 1", "\"version\": 2"), "newer");
        refused(&document("").replace("modeled", "hybrid"), "newer");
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
    }
}
