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

fn check_layout(name: &str, mode: &str, max_min_w: u64, max_min_h: u64) {
    let layout: Value = serde_json::from_str(&file(name)).unwrap();
    assert_eq!((&layout["format"], &layout["version"]), (&"oscairn.layout".into(), &2.into()), "{name}");
    assert_eq!(layout["screen"]["mode"].as_str(), Some(mode), "{name}");
    assert!(
        layout["screen"]["min"]["width"].as_u64().unwrap() <= max_min_w && layout["screen"]["min"]["height"].as_u64().unwrap() <= max_min_h,
        "{name}: screen.min"
    );
    let mut shown = BTreeSet::new();
    let mut pickers = 0;
    let mut pages = BTreeSet::new();
    let layouts_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Layouts");
    let check_param = |kind: &str, id: u32, page_title: &Value, shown: &mut BTreeSet<u32>| {
        let p = PARAMS.iter().find(|p| p.id == id).unwrap_or_else(|| panic!("{name}: no parameter {id}"));
        assert_eq!(p.is_stepped(), kind == "stepper", "{name}: {}", p.name);
        assert_eq!(p.flags & CLAP_PARAM_IS_HIDDEN, 0, "{name}: {} is hidden", p.name);
        shown.insert(id);
        let _ = page_title;
    };
    for page in layout["pages"].as_array().unwrap() {
        assert!(pages.insert(page["id"].as_str().unwrap()), "{name}: two pages have one id");
        let mut here = BTreeSet::new();
        for e in page["elements"].as_array().unwrap() {
            match e["element"].as_str().unwrap() {
                "item-picker" => {
                    pickers += 1;
                    assert_eq!(
                        (e["id"].as_str(), e["type"].as_str(), e["maxVersion"].as_u64()),
                        (Some(MODEL_PICKER), Some(FORMAT), Some(VERSION.into())),
                        "{name}"
                    );
                }
                kind @ ("knob" | "stepper" | "slider" | "switch") => {
                    let id = e["parameter"]["id"].as_u64().unwrap() as u32;
                    check_param(kind, id, &page["title"], &mut shown);
                    assert!(here.insert(id), "{name}: param {id} is twice on {}", page["title"]);
                }
                "widget" => {
                    assert_eq!(e["api"].as_u64(), Some(1), "{name}: widget api");
                    let src = e["source"].as_str().unwrap();
                    let full = layouts_dir.join(src);
                    let meta = std::fs::metadata(&full).unwrap_or_else(|err| panic!("{name}: {src}: {err}"));
                    assert!(meta.len() <= 16 * 1024, "{name}: {src} is {} bytes (> 16 KiB)", meta.len());
                    for p in e["parameters"].as_array().unwrap() {
                        let id = p["id"].as_u64().unwrap() as u32;
                        let def = PARAMS.iter().find(|d| d.id == id).unwrap_or_else(|| panic!("{name}: widget param {id}"));
                        assert_eq!(def.flags & CLAP_PARAM_IS_HIDDEN, 0, "{name}: {} is hidden", def.name);
                    }
                    for fb in e["fallback"].as_array().unwrap() {
                        let kind = fb["element"].as_str().unwrap();
                        let id = fb["parameter"]["id"].as_u64().unwrap() as u32;
                        check_param(kind, id, &page["title"], &mut shown);
                    }
                }
                other => panic!("{name}: an element this test does not know: {other}"),
            }
        }
    }
    assert_eq!(pickers, 1, "{name}");
    for p in PARAMS.iter().filter(|p| p.flags & CLAP_PARAM_IS_HIDDEN == 0) {
        assert!(shown.contains(&p.id), "{name}: {} is on no page", p.name);
    }
}

#[test]
fn the_layout_shows_every_parameter_and_nothing_else() {
    check_layout("Layouts/piano.json", "full", 960, 540);
    check_layout("Layouts/piano-compact.json", "compact", 640, 340);
    // All helper .slint files stay under the 16 KiB widget limit too.
    let widgets_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Layouts/widgets");
    for entry in std::fs::read_dir(&widgets_dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) == Some("slint") {
            let len = std::fs::metadata(&path).unwrap().len();
            assert!(len <= 16 * 1024, "{} is {len} bytes (> 16 KiB)", path.display());
        }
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
