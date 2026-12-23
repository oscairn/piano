// SPDX-License-Identifier: AGPL-3.0-or-later
//! The layout and the documentation agree with the plugin.
use oscairn_piano::model::{FORMAT, VERSION};
use oscairn_piano::{MODEL_PICKER, PARAMS};
use oscairn_plugin::clap_sys::ext::params::CLAP_PARAM_IS_HIDDEN;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::Path;

fn file(name: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

#[test]
fn the_layout_shows_every_parameter_and_nothing_else() {
    let layout: Value = serde_json::from_str(&file("Layouts/piano.json")).unwrap();
    assert_eq!((&layout["format"], &layout["version"]), (&"oscairn.layout".into(), &1.into()));
    // The FANTOM's Part Edit area.
    assert!(layout["screen"]["min"]["width"].as_u64().unwrap() <= 640 && layout["screen"]["min"]["height"].as_u64().unwrap() <= 340);
    let mut shown = BTreeSet::new();
    let mut pickers = 0;
    let mut pages = BTreeSet::new();
    for page in layout["pages"].as_array().unwrap() {
        assert!(pages.insert(page["id"].as_str().unwrap()), "two pages have one id");
        let mut here = BTreeSet::new();
        for e in page["elements"].as_array().unwrap() {
            match e["element"].as_str().unwrap() {
                "item-picker" => {
                    pickers += 1;
                    assert_eq!((e["id"].as_str(), e["type"].as_str(), e["maxVersion"].as_u64()), (Some(MODEL_PICKER), Some(FORMAT), Some(VERSION.into())));
                }
                kind @ ("knob" | "stepper") => {
                    let id = e["parameter"]["id"].as_u64().unwrap() as u32;
                    let p = PARAMS.iter().find(|p| p.id == id).unwrap_or_else(|| panic!("no parameter {id}"));
                    assert_eq!(p.is_stepped(), kind == "stepper", "{}", p.name);
                    assert_eq!(p.flags & CLAP_PARAM_IS_HIDDEN, 0, "{} is hidden", p.name);
                    assert!(here.insert(id), "{} is twice on {}", p.name, page["title"]);
                    shown.insert(id);
                }
                other => panic!("an element this test does not know: {other}"),
            }
        }
    }
    assert_eq!(pickers, 1);
    for p in PARAMS.iter().filter(|p| p.flags & CLAP_PARAM_IS_HIDDEN == 0) {
        assert!(shown.contains(&p.id), "{} is on no page", p.name);
    }
}

#[test]
fn the_type_is_the_readers() {
    let t: Value = serde_json::from_str(&file("Types/org.oscairn.piano/model.json")).unwrap();
    assert_eq!(t["id"], FORMAT);
    assert_eq!(t["recognize"]["format"], FORMAT);
    assert_eq!(t["folder"], format!("Items/{FORMAT}"));
    let suffix = t["recognize"]["folder"].as_str().unwrap();
    assert!(suffix.starts_with('.') && suffix.len() <= 16);
}

#[test]
fn the_parameter_table_is_the_plugins() {
    let docs = file("docs/parameters.md");
    let rows: Vec<Vec<&str>> = docs
        .lines()
        .filter(|l| l.starts_with("| ") && l[2..].starts_with(|c: char| c.is_ascii_digit()))
        .map(|l| l.trim_matches('|').split('|').map(str::trim).collect())
        .collect();
    assert_eq!(rows.len(), PARAMS.len());
    for (row, p) in rows.iter().zip(PARAMS) {
        let expected = [p.id.to_string(), p.name.into(), p.module.into(), p.text(p.min), p.text(p.max), p.text(p.default)];
        assert_eq!(row[..6], expected, "{}", p.name);
    }
}
