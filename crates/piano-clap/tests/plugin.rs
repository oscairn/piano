// SPDX-License-Identifier: AGPL-3.0-or-later
//! The plugin through its `clap_entry`, as a host has it.
use oscairn_piano::{clap_entry, id, model, MODEL_PICKER, PARAMS};
use oscairn_plugin::clap_sys::ext::params::{clap_plugin_params, CLAP_EXT_PARAMS};
use oscairn_plugin::clap_sys::process::CLAP_PROCESS_SLEEP;
use oscairn_plugin::sys;
use oscairn_plugin::testing::{Harness, NoteEnd, Send};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ffi::{c_char, CStr, CString};
use std::path::{Path, PathBuf};

const ID: &CStr = c"org.oscairn.piano";
const FRAMES: usize = 128;

struct Counting;
thread_local!(static COUNT: Cell<usize> = const { Cell::new(0) });
// SAFETY: the system's allocator, counted.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        COUNT.with(|c| c.set(c.get() + 1));
        // SAFETY: the caller's.
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        COUNT.with(|c| c.set(c.get() + 1));
        // SAFETY: the caller's.
        unsafe { System.dealloc(p, l) }
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

struct Rig {
    h: Harness,
    out: [Vec<f32>; 2],
}

impl Rig {
    fn new() -> Rig {
        Rig { h: Harness::new(&clap_entry, ID, 48_000.0, FRAMES as u32).unwrap(), out: [vec![0.0; FRAMES], vec![0.0; FRAMES]] }
    }
    /// One block; its loudest sample, whether it sleeps, and the notes it ended. Fails if the plugin allocated.
    fn block(&mut self, events: &[Send]) -> (f32, bool, Vec<NoteEnd>) {
        let before = COUNT.with(Cell::get);
        let (status, ended) = self.h.process(&mut [], &mut self.out, events);
        let after = COUNT.with(Cell::get);
        assert_eq!(after, before, "the audio thread allocated or freed memory");
        let ended = ended.to_vec();
        assert!(self.out.iter().flatten().all(|x| x.is_finite()));
        (self.out.iter().flatten().fold(0.0, |m, x| m.max(x.abs())), status == CLAP_PROCESS_SLEEP, ended)
    }
    fn blocks(&mut self, n: usize) -> (f32, bool, Vec<NoteEnd>) {
        let mut all = (0.0f32, false, Vec::new());
        for _ in 0..n {
            let (peak, sleeps, ended) = self.block(&[]);
            all = (all.0.max(peak), sleeps, [all.2, ended].concat());
        }
        all
    }
    fn value(&self, id: u32) -> f64 {
        // SAFETY: the table CLAP gives for this extension; a live plugin.
        unsafe {
            let params = self.h.extension::<clap_plugin_params>(CLAP_EXT_PARAMS.to_bytes_with_nul()).unwrap();
            let mut v = f64::NAN;
            assert!(params.get_value.unwrap()(self.h.plugin(), id, &mut v));
            v
        }
    }
    fn choice(&self) -> &sys::oscairn_plugin_item_choice {
        // SAFETY: the table oscairn-clap gives for this extension.
        unsafe { self.h.extension(sys::OSCAIRN_EXT_ITEM_CHOICE) }.expect("no oscairn.item-choice")
    }
    /// set_item with these texts; the reason when it is refused.
    fn choose(&self, picker: &str, type_: &str, item: Option<&sys::oscairn_item>) -> Result<(), String> {
        let (picker, type_) = (CString::new(picker).unwrap(), CString::new(type_).unwrap());
        let mut message = [0 as c_char; 256];
        let item = item.map_or(std::ptr::null(), std::ptr::from_ref);
        // SAFETY: a live plugin, and strings and buffers that outlive the call.
        let ok = unsafe { self.choice().set_item.unwrap()(self.h.plugin(), picker.as_ptr(), type_.as_ptr(), item, message.as_mut_ptr(), 256) };
        // SAFETY: the message is NUL-terminated within the buffer.
        ok.then_some(()).ok_or_else(|| unsafe { CStr::from_ptr(message.as_ptr()) }.to_str().unwrap().to_owned())
    }
    fn chosen(&self) -> Option<(String, String)> {
        let (mut id, mut sha) = ([0 as c_char; 65], [0 as c_char; 65]);
        // SAFETY: as choose.
        unsafe {
            let ok = self.choice().get_item.unwrap()(self.h.plugin(), c"model".as_ptr(), id.as_mut_ptr(), sha.as_mut_ptr());
            let text = |s: &[c_char]| CStr::from_ptr(s.as_ptr()).to_str().unwrap().to_owned();
            ok.then(|| (text(&id), text(&sha)))
        }
    }
    fn assets(&self) -> Vec<(String, String, bool)> {
        // SAFETY: the table oscairn-clap gives for this extension; a live plugin.
        unsafe {
            let a = self.h.extension::<sys::oscairn_plugin_asset_dependencies>(sys::OSCAIRN_EXT_ASSET_DEPENDENCIES).unwrap();
            let p = self.h.plugin();
            (0..a.count.unwrap()(p))
                .map(|i| {
                    let mut r = sys::oscairn_asset_ref { library: [0; 64], path: [0; 1024], sha256: [0; 65] };
                    assert!(a.get.unwrap()(p, i, &mut r));
                    let text = |s: &[c_char]| CStr::from_ptr(s.as_ptr()).to_str().unwrap().to_owned();
                    (text(&r.path), text(&r.sha256), a.optional.unwrap()(p, i))
                })
                .collect()
        }
    }
}

fn on(id: i32, key: i16, velocity: f64) -> Send {
    Send::NoteOn { time: 0, id, key, velocity }
}
fn off(id: i32, key: i16) -> Send {
    Send::NoteOff { time: 0, id, key }
}

/// A folder of its own, gone at the end.
struct Folder(PathBuf);
impl Folder {
    fn new(name: &str) -> Folder {
        let path = std::env::temp_dir().join(format!("oscairn-piano-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Folder(path)
    }
    /// A model with no soundboard and this id.
    fn model(&self, id: &str) -> sys::oscairn_item {
        let path = self.0.join(format!("{id}.json"));
        let text = format!(
            r#"{{"format": "{}", "version": 1, "info": {{"id": "{id}", "name": "Test"}}, "source": "modeled",
                "hammer": {{"knock": -60}}, "strings": {{"partials": 1}}, "soundboard": {{"modes": []}}}}"#,
            model::FORMAT
        );
        std::fs::write(&path, text).unwrap();
        item(id, &"a".repeat(64), &path)
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn item(id: &str, sha256: &str, path: &Path) -> sys::oscairn_item {
    fn put(s: &str, to: &mut [c_char]) {
        assert!(s.len() < to.len());
        for (to, b) in to.iter_mut().zip(s.bytes()) {
            *to = b as c_char;
        }
    }
    let mut i = sys::oscairn_item { version: 1, ..Default::default() };
    put(model::FORMAT, &mut i.type_);
    put(id, &mut i.id);
    put(sha256, &mut i.sha256);
    put(path.to_str().unwrap(), &mut i.path);
    i
}

#[test]
fn a_note_sounds_ends_and_sleeps() {
    let mut r = Rig::new();
    assert!(r.block(&[]).1, "awake with nothing to play");
    assert!(r.block(&[Send::NoteOn { time: 100, id: 7, key: 60, velocity: 0.8 }]).0 > 0.0, "a note's first samples come late");
    assert!(r.out[0][..100].iter().all(|x| *x == 0.0), "a note sounds before it is played");
    assert!(r.blocks(50).0 > 0.01);
    let (_, sleeps, ended) = r.block(&[off(7, 60)]);
    assert!(!sleeps && ended.is_empty());
    let (_, sleeps, ended) = r.blocks(2000);
    assert!(sleeps);
    assert_eq!(ended.iter().map(|n| (n.id, n.key)).collect::<Vec<_>>(), [(7, 60)]);
}

#[test]
fn midi_pedals_reach_the_dampers() {
    let level = |events: &[Send]| {
        let mut r = Rig::new();
        r.block(events);
        r.block(&[on(1, 60, 0.8)]);
        r.blocks(20);
        r.block(&[off(1, 60)]);
        r.blocks(300);
        r.blocks(20).0
    };
    let cc = |number, value| Send::Midi { time: 0, data: [0xb0, number, value] };
    let up = level(&[]);
    assert!(level(&[cc(64, 127)]) > 30.0 * up);
    assert!(level(&[cc(64, 127), cc(121, 0)]) < 3.0 * up + 1.0e-4);
    let mut r = Rig::new();
    r.block(&[on(1, 60, 0.8)]);
    r.block(&[cc(66, 127), off(1, 60)]);
    assert!(r.blocks(400).2.is_empty());
    r.block(&[cc(66, 0)]);
    assert_eq!(r.blocks(400).2.len(), 1);
}

#[test]
fn a_key_struck_again_ends_the_note_before() {
    let mut r = Rig::new();
    r.block(&[on(1, 60, 0.8)]);
    let ended = r.block(&[on(2, 60, 0.8)]).2;
    assert_eq!(ended.iter().map(|n| n.id).collect::<Vec<_>>(), [1]);
    // The first note's key-up is no longer anyone's; the second's is.
    r.block(&[off(1, 60)]);
    assert!(r.blocks(400).2.is_empty());
    r.block(&[off(2, 60)]);
    assert_eq!(r.blocks(800).2.len(), 1);
}

#[test]
fn a_choke_is_quick_and_notes_off_the_piano_end_at_once() {
    let mut r = Rig::new();
    let ended = r.block(&[on(1, 60, 0.8), on(2, 10, 0.8), on(3, 120, 0.8)]).2;
    assert_eq!(ended.iter().map(|n| n.id).collect::<Vec<_>>(), [2, 3]);
    r.blocks(10);
    r.block(&[Send::Choke { time: 0, id: 1, key: 60 }]);
    // 3 ms are over in the second block.
    assert_eq!(r.block(&[]).2.len(), 1);
}

#[test]
fn the_volume_expression_reaches_silence() {
    let mut r = Rig::new();
    r.block(&[on(1, 60, 0.8), Send::Param { time: 0, id: id::BOARD, value: -60.0 }, Send::Param { time: 0, id: id::RESONANCE, value: -60.0 }]);
    r.blocks(40);
    r.block(&[Send::Volume { time: 0, id: 1, key: 60, value: 0.0 }]);
    r.blocks(20);
    assert!(r.blocks(10).0 < 1.0e-4);
}

#[test]
fn every_parameter_changes_the_sound() {
    let play = |set: Option<(u32, f64)>| {
        let mut r = Rig::new();
        let mut sound = Vec::new();
        let param: Vec<Send> = set.iter().map(|&(id, value)| Send::Param { time: 0, id, value }).collect();
        r.block(&param);
        // The soft pedal and a half pedal, then more notes than the lowest limit, let go.
        let cc = |number, value| Send::Midi { time: 0, data: [0xb0, number, value] };
        r.block(&[cc(67, 127), cc(64, 70)]);
        for i in 0..10i16 {
            r.block(&[on(i.into(), 40 + 3 * i, 0.5)]);
            sound.extend(r.out.concat());
        }
        for _ in 0..40 {
            r.block(&[]);
            sound.extend(r.out.concat());
        }
        r.block(&[cc(64, 0)]);
        sound.extend(r.out.concat());
        for i in 0..10i16 {
            r.block(&[off(i.into(), 40 + 3 * i)]);
            sound.extend(r.out.concat());
        }
        sound
    };
    let plain = play(None);
    for p in PARAMS {
        // Mid Frequency says nothing while Mid is 0 dB.
        if p.id == id::MID_HZ {
            continue;
        }
        let value = if p.default == p.min { p.max } else { p.min };
        assert!(play(Some((p.id, value))) != plain, "{} does nothing", p.name);
    }
}

#[test]
fn a_state_round_trip_keeps_every_parameter_and_the_sound() {
    let mut a = Rig::new();
    for (i, p) in PARAMS.iter().enumerate() {
        let part = 0.2 + 0.6 * (i as f64 / PARAMS.len() as f64);
        a.block(&[Send::Param { time: 0, id: p.id, value: p.clamp(p.min + part * (p.max - p.min)) }]);
    }
    let state = a.h.save().unwrap();
    let mut b = Rig::new();
    assert!(b.h.load(&state));
    for p in PARAMS {
        assert_eq!(a.value(p.id), b.value(p.id), "{}", p.name);
    }
    assert_eq!(b.h.save().unwrap(), state);
    for r in [&mut a, &mut b] {
        r.block(&[on(1, 48, 0.7)]);
    }
    assert!(a.block(&[]).0 > 0.0);
    b.block(&[]);
    assert!(a.out == b.out);
    // Not a state: refused, and nothing moves.
    assert!(!b.h.load(&state[..state.len() / 2]) && !b.h.load(b"piano"));
    assert_eq!(b.value(id::LEVEL), a.value(id::LEVEL));
}

#[test]
fn an_item_is_chosen_played_saved_and_let_go() {
    let folder = Folder::new("choice");
    let mut r = Rig::new();
    let plain = r.h.save().unwrap();
    assert_eq!(r.chosen(), None);
    r.block(&[on(1, 60, 0.8)]);
    r.blocks(20);

    let small = folder.model("com.example.small");
    r.choose(MODEL_PICKER, model::FORMAT, Some(&small)).unwrap();
    assert_eq!(r.chosen(), Some(("com.example.small".into(), "a".repeat(64))));
    assert_eq!(r.assets(), [(format!("{}:com.example.small", model::FORMAT), "a".repeat(64), true)]);
    // Taken while a note sounds, on the audio thread, with nothing allocated (block checks).
    assert!(r.blocks(10).0 > 0.0);
    r.h.main_thread();
    let with = r.h.save().unwrap();
    assert_ne!(with, plain);

    // It sounds like another piano, and as in a fresh instance that chose it before playing.
    let sound = |r: &mut Rig| {
        r.block(&[on(9, 40, 0.8)]);
        r.block(&[]);
        r.out.clone()
    };
    let mut fresh = Rig::new();
    fresh.choose(MODEL_PICKER, model::FORMAT, Some(&small)).unwrap();
    assert!(sound(&mut fresh) != sound(&mut Rig::new()));

    r.choose(MODEL_PICKER, model::FORMAT, None).unwrap();
    assert_eq!((r.chosen(), r.assets().len()), (None, 0));
    assert_eq!(r.h.save().unwrap(), plain);
    // Many choices with no block between: only the last is played, none is lost (or leaked, under a leak checker).
    for _ in 0..5 {
        r.choose(MODEL_PICKER, model::FORMAT, Some(&small)).unwrap();
        r.choose(MODEL_PICKER, model::FORMAT, None).unwrap();
    }
    r.blocks(5);
}

#[test]
fn a_choice_that_cannot_be_played_is_refused_and_changes_nothing() {
    let folder = Folder::new("refused");
    let r = Rig::new();
    let good = folder.model("com.example.good");
    r.choose(MODEL_PICKER, model::FORMAT, Some(&good)).unwrap();
    let hybrid = folder.0.join("hybrid.json");
    std::fs::write(&hybrid, format!(r#"{{"format": "{}", "version": 1, "info": {{"id": "h", "name": "H"}}, "source": "hybrid"}}"#, model::FORMAT)).unwrap();
    let path = folder.0.join("com.example.good.json");
    for (picker, type_, item, reason) in [
        ("other", model::FORMAT, good, "one picker"),
        (MODEL_PICKER, "org.example.type", good, "one picker"),
        (MODEL_PICKER, model::FORMAT, item("com.example.good", "", &folder.0.join("none.json")), "cannot be read"),
        (MODEL_PICKER, model::FORMAT, item("com.example.other", "", &path), "not com.example.other"),
        (MODEL_PICKER, model::FORMAT, item("h", "", &hybrid), "must have \"notes\""),
        (MODEL_PICKER, model::FORMAT, item("h", "", Path::new("")), "no id or path"),
    ] {
        let said = r.choose(picker, type_, Some(&item)).unwrap_err();
        assert!(said.contains(reason), "{said:?} does not say {reason:?}");
        assert_eq!(r.chosen().unwrap().0, "com.example.good");
    }
}

#[test]
fn a_missing_model_plays_oscairn_and_the_state_keeps_naming_it() {
    let folder = Folder::new("missing");
    let mut a = Rig::new();
    a.choose(MODEL_PICKER, model::FORMAT, Some(&folder.model("com.example.gone"))).unwrap();
    a.block(&[Send::Param { time: 0, id: id::TONE, value: 40.0 }]);
    let state = a.h.save().unwrap();
    // The test host lists no installed items.
    let mut b = Rig::new();
    assert!(b.h.load(&state));
    assert_eq!((b.chosen(), b.value(id::TONE)), (None, 40.0));
    assert_eq!(b.assets()[0].0, format!("{}:com.example.gone", model::FORMAT));
    assert_eq!(b.h.save().unwrap(), state);
    assert!(b.block(&[on(1, 60, 0.8)]).0 > 0.0);
}

#[test]
fn it_offers_what_a_host_asks_an_instrument_for() {
    let r = Rig::new();
    for name in [c"clap.params", c"clap.state", c"clap.audio-ports", c"clap.note-ports"] {
        // SAFETY: only whether there is a table.
        assert!(unsafe { r.h.extension::<u8>(name.to_bytes_with_nul()) }.is_some(), "{name:?}");
    }
    for name in [sys::OSCAIRN_EXT_ITEM_CHOICE.as_slice(), sys::OSCAIRN_EXT_ASSET_DEPENDENCIES, sys::OSCAIRN_EXT_VOICE_BUDGET, sys::OSCAIRN_EXT_MEMORY] {
        // SAFETY: as above.
        assert!(unsafe { r.h.extension::<u8>(name) }.is_some());
    }
}

/// Encodes mono 48 kHz 16-bit PCM into verbatim 256-sample FLAC blocks for synthetic `.osp` test fixtures.
fn encode_verbatim_flac(pcm: &[i16]) -> (Vec<u8>, Vec<u32>) {
    use samplepack::flac;
    let mut data = Vec::new();
    let mut table = vec![0u32];
    for (idx, chunk) in pcm.chunks(256).enumerate() {
        // 256 samples (bcode=8), 48 kHz (rcode=10), mono (0), 16-bit (4).
        let mut frame = vec![0xFF, 0xF8, (8 << 4) | 10, 4 << 1];
        let mut num = [0u8; 7];
        let nlen = flac::coded_number(idx as u32, &mut num);
        frame.extend_from_slice(&num[..nlen]);
        frame.push(flac::crc8(&frame));
        // Verbatim subframe: 0b0_000001_0 = 0x02, then big-endian i16 samples.
        frame.push(0x02);
        for &s in chunk {
            frame.extend_from_slice(&s.to_be_bytes());
        }
        let crc = flac::crc16(&frame);
        frame.extend_from_slice(&crc.to_be_bytes());
        data.extend_from_slice(&frame);
        table.push(data.len() as u32);
    }
    (data, table)
}

/// Writes a synthetic `.osp` pack containing one or more mono 48 kHz samples, returning their SampleIds.
fn write_synthetic_pack(path: &Path, samples: &[Vec<i16>]) -> Vec<[u8; 32]> {
    use samplepack::pack::{self, IndexEntry, RecordParams, VerifyScratch, PAGE};
    let mut file = vec![0u8; PAGE];
    pack::write_pack_header(&mut file).unwrap();
    let mut vs = VerifyScratch::new();
    let mut entries = Vec::new();
    let mut ids = Vec::new();
    for pcm in samples {
        let (frame_data, table) = encode_verbatim_flac(pcm);
        let p = RecordParams {
            channels: 1,
            rate: 48_000,
            block_size: 256,
            frames: pcm.len() as u32,
            window: 0,
            credit: "synthetic test",
            frame_data: &frame_data,
            table: &table,
        };
        let len = pack::record_len(&p).unwrap();
        let offset = file.len() as u64;
        let mut rec = vec![0u8; len];
        let info = pack::write_record(&p, &mut vs, &mut rec).unwrap();
        if !entries.iter().any(|e: &IndexEntry| e.id == info.id) {
            file.extend_from_slice(&rec);
            entries.push(IndexEntry { id: info.id, offset, length: len as u64, preload: PAGE as u64 });
        }
        ids.push(info.id);
    }
    let tlen = pack::trailer_len(entries.len()).unwrap();
    let toff = file.len() as u64;
    let mut trailer = vec![0u8; tlen];
    pack::write_trailer(&entries, toff, &mut trailer).unwrap();
    file.extend_from_slice(&trailer);
    std::fs::write(path, &file).unwrap();
    ids
}

fn write_synthetic_waveform(path: &Path, ids: &[[u8; 32]]) -> [u8; 32] {
    use samplepack::waveform::{self, KeyBank, Waveform};
    let banks = [
        KeyBank { key_lo: 21, key_hi: 108, vel_lo: 1, vel_hi: 63, root: 69, sample: 0, ..Default::default() },
        KeyBank { key_lo: 21, key_hi: 108, vel_lo: 64, vel_hi: 127, root: 69, sample: 1, ..Default::default() },
    ];
    let len = waveform::file_len(&banks, ids).unwrap();
    let mut buf = vec![0u8; len];
    waveform::build(&banks, ids, &mut buf).unwrap();
    let wf_id = Waveform::parse(&buf).unwrap().id();
    std::fs::write(path, &buf).unwrap();
    wf_id
}

#[test]
fn sampled_and_hybrid_models_load_play_and_report_assets_and_memory() {
    let folder = Folder::new("sampled-hybrid");
    let sine = |hz: f64, amp: f64| -> Vec<i16> {
        (0..4096)
            .map(|i| {
                let t = i as f64 / 48_000.0;
                (amp * (-t * 2.0).exp() * (std::f64::consts::TAU * hz * t).sin() * 28_000.0) as i16
            })
            .collect()
    };
    let ids = write_synthetic_pack(&folder.0.join("piano.osp"), &[sine(440.0, 0.35), sine(440.0, 0.85)]);
    let wf_id = write_synthetic_waveform(&folder.0.join("notes.owf"), &ids);
    let wf_hex: String = wf_id.iter().map(|b| format!("{b:02x}")).collect();

    for source in ["sampled", "hybrid"] {
        let doc_path = folder.0.join(format!("{source}.json"));
        let model_id = format!("com.example.{source}");
        let text = format!(
            r#"{{"format": "{}", "version": 1, "info": {{"id": "{model_id}", "name": "{source}"}}, "source": "{source}", "notes": {{"waveform": "notes.owf"}}}}"#,
            model::FORMAT
        );
        std::fs::write(&doc_path, text).unwrap();
        let it = item(&model_id, &"b".repeat(64), &doc_path);

        let mut r = Rig::new();
        r.choose(MODEL_PICKER, model::FORMAT, Some(&it)).unwrap();
        // Assets list the model item, waveform, and both samples.
        let assets = r.assets();
        assert!(assets.iter().any(|(p, _, _)| p == &format!("{}:{model_id}", model::FORMAT)));
        assert!(assets.iter().any(|(p, _, _)| p == &format!("waveform:{wf_hex}")));
        assert_eq!(assets.iter().filter(|(p, _, _)| p.starts_with("sample:")).count(), 2);

        // Memory reports non-zero asset_bytes for loaded PCM.
        // SAFETY: live plugin and valid memory extension table.
        let mem = unsafe {
            let m = r.h.extension::<sys::oscairn_plugin_memory>(sys::OSCAIRN_EXT_MEMORY).unwrap();
            let mut info = sys::oscairn_memory_t::default();
            assert!(m.estimate.unwrap()(r.h.plugin(), 48_000.0, 128, &mut info));
            info
        };
        assert!(mem.asset_bytes > 0, "{source}: expected asset_bytes > 0");

        // Zero allocations on the audio thread while playing soft & loud notes + sustain pedal.
        let (soft_peak, _, _) = r.block(&[on(1, 69, 0.3)]);
        let (soft_more, _, _) = r.blocks(10);
        let soft = soft_peak.max(soft_more);
        r.block(&[Send::Choke { time: 0, id: 1, key: 69 }]);
        r.blocks(20);
        let (loud_peak, _, _) = r.block(&[on(2, 69, 0.95)]);
        let (loud_more, _, _) = r.blocks(10);
        let loud = loud_peak.max(loud_more);
        assert!(soft > 0.01 && loud > soft * 1.4, "{source}: soft={soft} loud={loud}");

        // Switching back to built-in Oscairn while playing succeeds cleanly with zero audio-thread allocs.
        r.choose(MODEL_PICKER, model::FORMAT, None).unwrap();
        r.blocks(4);
        r.h.main_thread();
        assert_eq!(r.chosen(), None);
    }
}

/// Version 2 of the documents, played through the plugin: `block` checks that nothing is allocated.
#[test]
fn a_model_of_97_keys_plays_down_to_c0() {
    let folder = Folder::new("imperial");
    let path = folder.0.join("imperial.json");
    let text = format!(
        r#"{{"format": "{}", "version": 2, "info": {{"id": "com.example.imperial", "name": "Imperial"}}, "source": "modeled", "lowKey": 12,
            "voicing": [{{"key": 12, "level": 2, "brightness": -1}}], "hammer": {{"muffler": {{}}}}, "strings": {{"phantom": 3, "duplex": {{"from": 60}}}},
            "soundboard": {{"mics": {{"stage": {{"low": 2}}}}}}, "pickup": {{"blend": 0.5}}, "keyBottom": {{}}}}"#,
        model::FORMAT
    );
    std::fs::write(&path, text).unwrap();
    let mut r = Rig::new();
    // The built-in piano has no such key.
    assert_eq!(r.block(&[on(1, 12, 0.8)]).2.len(), 1);
    r.choose(MODEL_PICKER, model::FORMAT, Some(&item("com.example.imperial", &"d".repeat(64), &path))).unwrap();
    r.block(&[]);
    let mut ended = Vec::new();
    for key in 12..=108 {
        let (_, _, now) = r.block(&[on(key.into(), key, 0.8)]);
        ended.extend(now);
        assert!(r.blocks(4).0 > 1.0e-4, "key {key} is silent");
    }
    assert!(ended.is_empty(), "{ended:?}");
    assert_eq!(r.block(&[on(200, 11, 0.8), on(201, 109, 0.8)]).2.iter().map(|n| n.id).collect::<Vec<_>>(), [200, 201]);
    // Back to 88 keys with all 97 sounding.
    r.choose(MODEL_PICKER, model::FORMAT, None).unwrap();
    r.blocks(4);
    let all: Vec<Send> = (12..=108).map(|key| off(key.into(), key)).collect();
    r.block(&all);
    let (_, sleeps, ended) = r.blocks(4000);
    assert!(sleeps);
    assert_eq!(ended.len(), 97);
}

#[test]
fn a_recorded_onset_plays_over_modeled_strings() {
    let folder = Folder::new("onset");
    let burst = |frames: usize| -> Vec<i16> {
        let mut seed = 1u32;
        (0..frames)
            .map(|i| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (f64::from((seed >> 16) as i16) * 0.3 * (1.0 - i as f64 / frames as f64)) as i16
            })
            .collect()
    };
    let write = |name: &str, frames: usize| {
        let ids = write_synthetic_pack(&folder.0.join(format!("{name}.osp")), &[burst(frames), burst(frames + 256)]);
        write_synthetic_waveform(&folder.0.join(format!("{name}.owf")), &ids);
        let path = folder.0.join(format!("{name}.json"));
        let text = format!(
            r#"{{"format": "{}", "version": 2, "info": {{"id": "com.example.{name}", "name": "Onset"}}, "source": "hybrid", "onset": {{"waveform": "{name}.owf"}}}}"#,
            model::FORMAT
        );
        std::fs::write(&path, text).unwrap();
        item(&format!("com.example.{name}"), &"e".repeat(64), &path)
    };
    let short = write("short", 2048);
    let mut r = Rig::new();
    r.choose(MODEL_PICKER, model::FORMAT, Some(&short)).unwrap();
    assert_eq!(r.assets().iter().filter(|(p, _, _)| p.starts_with("sample:")).count(), 2);
    let mut plain = Rig::new();
    for r in [&mut r, &mut plain] {
        r.block(&[on(1, 60, 0.8)]);
    }
    assert!(r.out != plain.out);
    // The strings ring on long after the 43 ms the onset has, and the note ends as any other.
    r.blocks(100);
    assert!(r.blocks(10).0 > 1.0e-3);
    r.block(&[on(2, 60, 0.9)]);
    r.block(&[off(2, 60)]);
    let (_, sleeps, ended) = r.blocks(3000);
    assert!(sleeps && ended.iter().map(|n| n.id).eq([2]));
    r.block(&[on(3, 60, 0.8)]);
    r.choose(MODEL_PICKER, model::FORMAT, None).unwrap();
    r.blocks(4);
    r.h.main_thread();
    // A whole note is no onset.
    let said = r.choose(MODEL_PICKER, model::FORMAT, Some(&write("long", 60_160))).unwrap_err();
    assert!(said.contains("longer than 1 s"), "{said}");
}

#[test]
fn polyphony_256_voices_memory_and_voice_budget() {
    let folder = Folder::new("polyphony-256");
    let sine: Vec<i16> = (0..16_384)
        .map(|i| {
            let t = i as f64 / 48_000.0;
            (0.6 * (std::f64::consts::TAU * 440.0 * t).sin() * 28_000.0) as i16
        })
        .collect();
    let ids = write_synthetic_pack(&folder.0.join("piano.osp"), &[sine.clone(), sine]);
    let _wf_id = write_synthetic_waveform(&folder.0.join("notes.owf"), &ids);
    let doc_path = folder.0.join("sampled.json");
    let model_id = "com.example.poly256";
    let text = format!(
        r#"{{"format": "{}", "version": 1, "info": {{"id": "{model_id}", "name": "poly256"}}, "source": "sampled", "notes": {{"waveform": "notes.owf"}}}}"#,
        model::FORMAT
    );
    std::fs::write(&doc_path, text).unwrap();
    let it = item(model_id, &"c".repeat(64), &doc_path);

    let mut r = Rig::new();
    r.choose(MODEL_PICKER, model::FORMAT, Some(&it)).unwrap();
    // Hold sustain pedal and strike 260 notes across the 88 keys with zero audio-thread allocations.
    r.block(&[Send::Midi { time: 0, data: [0xb0, 64, 127] }]);
    let events: Vec<Send> = (0..260).map(|i| on(1000 + i, 21 + (i % 88) as i16, 0.75)).collect();
    let (peak, sleeps, _) = r.block(&events);
    assert!(peak > 0.01 && !sleeps);
    r.blocks(6);

    // SAFETY: live plugin and valid extension tables.
    unsafe {
        let m = r.h.extension::<sys::oscairn_plugin_memory>(sys::OSCAIRN_EXT_MEMORY).unwrap();
        let mut info = sys::oscairn_memory_t::default();
        assert!(m.estimate.unwrap()(r.h.plugin(), 48_000.0, 128, &mut info));
        assert!(info.context_bytes > 0 && info.asset_bytes > 0);

        let vb = r.h.extension::<sys::oscairn_plugin_voice_budget>(sys::OSCAIRN_EXT_VOICE_BUDGET).unwrap();
        let mut cost = -1.0;
        assert_eq!(vb.active_voices.unwrap()(r.h.plugin(), &mut cost), 256);
        let mut reported = [sys::oscairn_voice_budget_note::default(); 256];
        assert_eq!(vb.notes.unwrap()(r.h.plugin(), reported.as_mut_ptr(), 256), 256);

        // Host voice-budget cap brings 256 voices down cleanly (e.g. FANTOM-0 CPU budget).
        vb.set_limits.unwrap()(r.h.plugin(), 32, std::ptr::null(), 0);
    }
    r.blocks(8);
    // SAFETY: live plugin and valid extension table.
    unsafe {
        let vb = r.h.extension::<sys::oscairn_plugin_voice_budget>(sys::OSCAIRN_EXT_VOICE_BUDGET).unwrap();
        let mut cost = -1.0;
        assert_eq!(vb.active_voices.unwrap()(r.h.plugin(), &mut cost), 32);
    }
}

/// Every saved test state under `tests/states/<version>/*.state` opens cleanly, round-trips through
/// `state.save`, and renders finite, non-silent audio. The packages repository's `state-check` uses
/// these same files against published builds.
#[test]
fn saved_test_states_open_and_sound() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/states");
    let mut count = 0usize;
    for entry in std::fs::read_dir(&dir).expect("tests/states directory") {
        let vdir = entry.unwrap().path();
        if !vdir.is_dir() {
            continue;
        }
        let version = vdir.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let expected_params = match version {
            "0.1.0" | "0.2.0" => 24,
            _ => 26,
        };
        let mut files: Vec<PathBuf> =
            std::fs::read_dir(&vdir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().and_then(|s| s.to_str()) == Some("state")).collect();
        files.sort();
        for file in files {
            let bytes = std::fs::read(&file).unwrap();
            let mut r = Rig::new();
            assert!(r.h.load(&bytes), "failed to load {}", file.display());
            // What the state holds is kept, and what it does not know of is at its default.
            let saved = oscairn_plugin::read_state(&bytes).unwrap().unwrap().values;
            assert_eq!(saved.len(), expected_params, "{} parameter count mismatch for {version}", file.display());
            for p in PARAMS {
                let expected = saved.iter().find(|(id, _)| *id == p.id).map_or(p.default, |(_, value)| *value);
                assert_eq!(r.value(p.id), expected, "{} in {}", p.name, file.display());
            }
            let again = r.h.save().unwrap();
            let mut r2 = Rig::new();
            assert!(r2.h.load(&again), "failed to reload saved state for {}", file.display());
            assert_eq!(r2.h.save().unwrap(), again, "re-saved round-trip mismatch for {}", file.display());
            let (peak1, _, _) = r.block(&[on(1, 60, 0.8)]);
            let (peak2, _, _) = r2.block(&[on(1, 60, 0.8)]);
            assert!(peak1 > 0.001, "silent audio for {} (peak={peak1})", file.display());
            assert_eq!(peak1, peak2, "audio diverged after re-save for {}", file.display());
            count += 1;
        }
    }
    assert!(count >= 12, "expected at least 12 saved test states, found {count}");
}

#[test]
fn wildcard_choke_and_cc120_cc123_release_sustained_notes() {
    let cases = [
        ("wildcard NOTE_CHOKE", Send::Choke { time: 0, id: -1, key: -1 }),
        ("CC 120 All Sound Off", Send::Midi { time: 0, data: [0xb0, 120, 0] }),
        ("CC 123 All Notes Off", Send::Midi { time: 0, data: [0xb0, 123, 0] }),
    ];
    for (label, panic_ev) in cases {
        let mut r = Rig::new();
        // Hold sustain pedal, play C4 (released under pedal) and E4 (still held).
        r.block(&[Send::Midi { time: 0, data: [0xb0, 64, 127] }, on(1, 60, 0.8), on(2, 64, 0.8)]);
        r.block(&[off(1, 60)]);
        assert!(r.blocks(20).0 > 0.005, "{label}: sustain holds notes");

        let mut ended = r.block(&[panic_ev]).2;
        let (_, sleeps, more) = r.blocks(4000);
        ended.extend(more);
        assert!(sleeps, "{label}: plugin should release and sleep while sustain was held");
        assert!(ended.iter().any(|e| e.id == 1), "{label}: sustained note 1 must end");
        assert!(ended.iter().any(|e| e.id == 2), "{label}: held note 2 must end");
    }
}

#[test]
#[ignore = "regenerates tests/states/0.1.0/*.state"]
fn generate_0_1_0_states() {
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/states/0.1.0");
    std::fs::create_dir_all(&out).unwrap();
    let param = |pid, value| Send::Param { time: 0, id: pid, value };
    let cases: &[(&str, &[Send])] = &[
        ("default-oscairn.state", &[]),
        ("bright-concert.state", &[param(id::HARDNESS, 0.78), param(id::TONE, 0.65), param(id::RESONANCE, 0.7), param(id::WIDTH, 0.85)]),
        ("soft-intimate.state", &[param(id::HARDNESS, 0.25), param(id::TONE, 0.3), param(id::DECAY, 0.6), param(id::BOARD, 0.65)]),
    ];
    for (name, events) in cases {
        let mut r = Rig::new();
        if !events.is_empty() {
            r.block(events);
        }
        let bytes = r.h.save().unwrap();
        std::fs::write(out.join(name), bytes).unwrap();
    }
}

/// Serializes tests that inspect or mutate process-global `oscairn_sample_io::hooks`.
static STREAM_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct StallGuard;
impl StallGuard {
    fn on() -> Self {
        oscairn_sample_io::hooks::stall(true);
        Self
    }
}
impl Drop for StallGuard {
    fn drop(&mut self) {
        oscairn_sample_io::hooks::stall(false);
    }
}

/// Encodes stereo 48 kHz 16-bit interleaved PCM into verbatim 256-sample FLAC blocks.
fn encode_verbatim_flac_stereo(pcm: &[i16]) -> (Vec<u8>, Vec<u32>) {
    use samplepack::flac;
    let mut data = Vec::new();
    let mut table = vec![0u32];
    for (idx, chunk) in pcm.chunks(256 * 2).enumerate() {
        // 256 samples (bcode=8), 48 kHz (rcode=10), independent stereo (ch=1), 16-bit (4).
        let mut frame = vec![0xFF, 0xF8, (8 << 4) | 10, (1 << 4) | (4 << 1)];
        let mut num = [0u8; 7];
        let nlen = flac::coded_number(idx as u32, &mut num);
        frame.extend_from_slice(&num[..nlen]);
        frame.push(flac::crc8(&frame));
        for ch in 0..2 {
            frame.push(0x02);
            for pair in chunk.chunks_exact(2) {
                frame.extend_from_slice(&pair[ch].to_be_bytes());
            }
        }
        let crc = flac::crc16(&frame);
        frame.extend_from_slice(&crc.to_be_bytes());
        data.extend_from_slice(&frame);
        table.push(data.len() as u32);
    }
    (data, table)
}

/// Encodes `blocks * 1024` mono 48 kHz samples as constant-subframe FLAC blocks (tiny on disk, huge decoded PCM).
fn encode_constant_flac_blocks(blocks: usize, amp: i16) -> (Vec<u8>, Vec<u32>) {
    use samplepack::flac;
    let mut data = Vec::new();
    let mut table = vec![0u32];
    for idx in 0..blocks {
        // 1024 samples (bcode=10), 48 kHz (rcode=10), mono (0), 16-bit (4).
        let mut frame = vec![0xFF, 0xF8, (10 << 4) | 10, 4 << 1];
        let mut num = [0u8; 7];
        let nlen = flac::coded_number(idx as u32, &mut num);
        frame.extend_from_slice(&num[..nlen]);
        frame.push(flac::crc8(&frame));
        // Constant subframe (0x00) with alternating sign per block so audio is an audible square wave.
        frame.push(0x00);
        let sample = if idx % 2 == 0 { amp } else { -amp };
        frame.extend_from_slice(&sample.to_be_bytes());
        let crc = flac::crc16(&frame);
        frame.extend_from_slice(&crc.to_be_bytes());
        data.extend_from_slice(&frame);
        table.push(data.len() as u32);
    }
    (data, table)
}

#[test]
fn streamed_playback_is_bit_exact_with_ram_resident() {
    let _guard = STREAM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let folder = Folder::new("stream-bit-exact");

    // 32,768 frames (~683 ms at 48 kHz) > 250 ms preload head (12,000 frames).
    let mono_pcm: Vec<i16> = (0..32_768)
        .map(|i| {
            let t = i as f64 / 48_000.0;
            let sig = 0.6 * (std::f64::consts::TAU * 220.0 * t).sin() + 0.3 * (std::f64::consts::TAU * 554.37 * t).sin();
            (sig * (-t * 1.2).exp() * 26_000.0) as i16
        })
        .collect();
    let stereo_pcm: Vec<i16> = (0..32_768)
        .flat_map(|i| {
            let t = i as f64 / 48_000.0;
            let env = (-t * 1.1).exp() * 24_000.0;
            let l = ((std::f64::consts::TAU * 330.0 * t).sin() * env) as i16;
            let r = ((std::f64::consts::TAU * 440.0 * t).cos() * env) as i16;
            [l, r]
        })
        .collect();

    // Write a pack with 1 mono sample and 1 stereo sample.
    let pack_path = folder.0.join("piano.osp");
    let ids = {
        use samplepack::pack::{self, IndexEntry, RecordParams, VerifyScratch, PAGE};
        let mut file = vec![0u8; PAGE];
        pack::write_pack_header(&mut file).unwrap();
        let mut vs = VerifyScratch::new();
        let mut entries = Vec::new();
        let mut ids = Vec::new();

        let (fd0, tbl0) = encode_verbatim_flac(&mono_pcm);
        let (fd1, tbl1) = encode_verbatim_flac_stereo(&stereo_pcm);
        for (ch, frames, fd, tbl) in [(1u8, 32_768u32, fd0, tbl0), (2u8, 32_768u32, fd1, tbl1)] {
            let p = RecordParams { channels: ch, rate: 48_000, block_size: 256, frames, window: 0, credit: "bit-exact test", frame_data: &fd, table: &tbl };
            let len = pack::record_len(&p).unwrap();
            let offset = file.len() as u64;
            let mut rec = vec![0u8; len];
            let info = pack::write_record(&p, &mut vs, &mut rec).unwrap();
            file.extend_from_slice(&rec);
            entries.push(IndexEntry { id: info.id, offset, length: len as u64, preload: PAGE as u64 });
            ids.push(info.id);
        }
        let tlen = pack::trailer_len(entries.len()).unwrap();
        let toff = file.len() as u64;
        let mut trailer = vec![0u8; tlen];
        pack::write_trailer(&entries, toff, &mut trailer).unwrap();
        file.extend_from_slice(&trailer);
        std::fs::write(&pack_path, &file).unwrap();
        ids
    };

    // Waveform with mono one-shot (low velocity), stereo one-shot (mid velocity), and looped mono (high velocity).
    {
        use samplepack::waveform::{self, KeyBank};
        let banks = [
            KeyBank { key_lo: 21, key_hi: 108, vel_lo: 1, vel_hi: 42, root: 60, sample: 0, ..Default::default() },
            KeyBank { key_lo: 21, key_hi: 108, vel_lo: 43, vel_hi: 84, root: 60, sample: 1, ..Default::default() },
            KeyBank {
                key_lo: 21,
                key_hi: 108,
                vel_lo: 85,
                vel_hi: 127,
                root: 60,
                sample: 0,
                loop_mode: 1,
                loop_start: 16_000,
                loop_end: 24_000,
                ..Default::default()
            },
        ];
        let len = waveform::file_len(&banks, &ids).unwrap();
        let mut buf = vec![0u8; len];
        waveform::build(&banks, &ids, &mut buf).unwrap();
        std::fs::write(folder.0.join("notes.owf"), &buf).unwrap();
    }

    let spec = model::NotesSpec { waveform: model::WaveformRef::Local("notes.owf".into()), pedal_down: false, soft: None };
    let (ram_bank, _) = model::load_samples_with_policy(&spec, &folder.0, &model::NoResolver, model::LoadPolicy { whole: true, ..Default::default() }).unwrap();
    let (stream_bank, _) = model::load_samples_with_policy(&spec, &folder.0, &model::NoResolver, model::LoadPolicy::default()).unwrap();

    assert!(!ram_bank.has_streams());
    assert!(stream_bank.has_streams());
    assert!(stream_bank.bytes() < ram_bank.bytes());

    let core_model = oscairn_piano_core::Model::oscairn();
    let mut ram_eng = oscairn_piano_core::Engine::<oscairn_piano_core::AnySource>::new(oscairn_piano_core::prepare_any(
        &core_model,
        oscairn_piano_core::SourceKind::Sampled,
        Some(ram_bank),
        48_000.0,
    ));
    let mut stream_eng = oscairn_piano_core::Engine::<oscairn_piano_core::AnySource>::new(oscairn_piano_core::prepare_any(
        &core_model,
        oscairn_piano_core::SourceKind::Sampled,
        Some(stream_bank),
        48_000.0,
    ));
    let (streamer, streams) = oscairn_sample_io::Streamer::new().unwrap();
    stream_eng.set_streams(Box::new(streams));
    stream_eng.offline_switch().unwrap().set(true);

    let params = oscairn_piano_core::Params::default();
    // Strike mono one-shot (transposed +3 semitones -> fractional step), stereo one-shot (root), and looped mono.
    for &(key, vel) in &[(63 - 12, 0.25f32), (60 - 12, 0.55f32), (65 - 12, 0.90f32)] {
        ram_eng.strike(key, vel, &params);
        stream_eng.strike(key, vel, &params);
    }

    // Render 36,000 frames (well past the 12,000-frame head, past loop boundary, and past one-shot end).
    let mut peak = 0.0f32;
    let mut l_ram = [0.0f32; 128];
    let mut r_ram = [0.0f32; 128];
    let mut l_str = [0.0f32; 128];
    let mut r_str = [0.0f32; 128];
    for block in 0..282 {
        ram_eng.render(&params, &mut l_ram, &mut r_ram, |_, _| {});
        stream_eng.render(&params, &mut l_str, &mut r_str, |_, _| {});
        if stream_eng.take_stream_wake() {
            streamer.wake();
        }
        assert_eq!(l_ram, l_str, "left channel diverged at block {block}");
        assert_eq!(r_ram, r_str, "right channel diverged at block {block}");
        for &s in l_str.iter().chain(&r_str) {
            peak = peak.max(s.abs());
        }
    }
    assert!(peak > 0.05, "expected non-silent output, got peak={peak}");
    drop(stream_eng);
    drop(streamer);
}

#[test]
fn short_samples_stay_ram_resident_and_long_samples_stream_per_sample() {
    let _guard = STREAM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let folder = Folder::new("per-sample-stream");

    let sine = |frames: usize, hz: f64| -> Vec<i16> {
        (0..frames).map(|i| (0.6 * (std::f64::consts::TAU * hz * i as f64 / 48_000.0).sin() * 24_000.0) as i16).collect()
    };

    // Part A: Short samples (<= 250 ms preload window) stay 100% RAM-resident with zero Streamer / disk-thread wakes.
    let short_dir = folder.0.join("short");
    std::fs::create_dir_all(&short_dir).unwrap();
    let short_ids = write_synthetic_pack(&short_dir.join("short.osp"), &[sine(4096, 440.0), sine(4096, 880.0)]);
    write_synthetic_waveform(&short_dir.join("short.owf"), &short_ids);
    let short_doc = short_dir.join("short.json");
    let text = format!(
        r#"{{"format": "{}", "version": 1, "info": {{"id": "com.example.shortbank", "name": "Short"}}, "source": "sampled", "notes": {{"waveform": "short.owf"}}}}"#,
        model::FORMAT
    );
    std::fs::write(&short_doc, text).unwrap();

    let (_, short_bank, _) = model::load(&short_doc, &model::NoResolver).unwrap();
    assert!(!short_bank.unwrap().has_streams(), "samples <= preload_frames must stay 100% RAM-resident");

    let mut r = Rig::new();
    let it = item("com.example.shortbank", &"f".repeat(64), &short_doc);
    r.choose(MODEL_PICKER, model::FORMAT, Some(&it)).unwrap();
    let wakes_before = oscairn_sample_io::hooks::wakes();
    let (p0, _, _) = r.block(&[on(1, 69, 0.8)]);
    let (p1, _, _) = r.blocks(40);
    assert!(p0.max(p1) > 0.05);
    assert_eq!(oscairn_sample_io::hooks::wakes(), wakes_before, "RAM-resident bank must trigger zero disk-thread wakeups");

    // Part B: Long samples (> 250 ms preload window) stream automatically regardless of small total bank size.
    let long_ids = write_synthetic_pack(&folder.0.join("small_long.osp"), &[sine(20_480, 440.0), sine(20_480, 880.0)]);
    write_synthetic_waveform(&folder.0.join("small_long.owf"), &long_ids);
    let long_doc = folder.0.join("small_long.json");
    let text = format!(
        r#"{{"format": "{}", "version": 1, "info": {{"id": "com.example.smalllong", "name": "SmallLong"}}, "source": "sampled", "notes": {{"waveform": "small_long.owf"}}}}"#,
        model::FORMAT
    );
    std::fs::write(&long_doc, text).unwrap();

    let (_, long_bank, _) = model::load(&long_doc, &model::NoResolver).unwrap();
    let long_bank = long_bank.unwrap();
    assert!(long_bank.has_streams(), "samples > preload_frames must stream regardless of total bank size");
    assert!(long_bank.bytes() < 20_480 * 2 * 2, "streamed bank should only preload attack heads");
}

#[test]
fn large_model_over_128_mib_loads_streams_with_no_alloc_and_accurate_memory() {
    let _guard = STREAM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let folder = Folder::new("large-140mib");

    // 140 samples * 524,288 frames * 2 bytes = 140 MiB decoded PCM (> 128 MiB old cap, > 64 MiB stream threshold),
    // compressed with constant-subframe FLAC so the pack is < 1 MiB on disk and writes/loads in milliseconds.
    let num_samples = 140usize;
    let blocks_per_sample = 512usize; // 512 * 1024 = 524,288 frames (~10.9 s at 48 kHz) = 1 MiB decoded PCM each.
    let frames_per_sample = (blocks_per_sample * 1024) as u32;
    let pack_path = folder.0.join("grand.osp");
    let ids = {
        use samplepack::pack::{self, IndexEntry, RecordParams, VerifyScratch, PAGE};
        let mut file = vec![0u8; PAGE];
        pack::write_pack_header(&mut file).unwrap();
        let mut vs = VerifyScratch::new();
        let mut entries = Vec::with_capacity(num_samples);
        let mut ids = Vec::with_capacity(num_samples);
        for i in 0..num_samples {
            let amp = 4000 + (i as i16) * 80;
            let (fd, tbl) = encode_constant_flac_blocks(blocks_per_sample, amp);
            let p = RecordParams {
                channels: 1,
                rate: 48_000,
                block_size: 1024,
                frames: frames_per_sample,
                window: 0,
                credit: "large 140 MiB test",
                frame_data: &fd,
                table: &tbl,
            };
            let len = pack::record_len(&p).unwrap();
            let offset = file.len() as u64;
            let mut rec = vec![0u8; len];
            let info = pack::write_record(&p, &mut vs, &mut rec).unwrap();
            file.extend_from_slice(&rec);
            entries.push(IndexEntry { id: info.id, offset, length: len as u64, preload: PAGE as u64 });
            ids.push(info.id);
        }
        let tlen = pack::trailer_len(entries.len()).unwrap();
        let toff = file.len() as u64;
        let mut trailer = vec![0u8; tlen];
        pack::write_trailer(&entries, toff, &mut trailer).unwrap();
        file.extend_from_slice(&trailer);
        std::fs::write(&pack_path, &file).unwrap();
        ids
    };

    // Map all 140 samples across keys 21..=108 (two velocity layers for the first 52 keys, one for the rest).
    {
        use samplepack::waveform::{self, KeyBank};
        let mut banks = Vec::with_capacity(num_samples);
        for i in 0..num_samples {
            let key = 21 + (i % 88) as u8;
            let (vel_lo, vel_hi) = if i < 88 { (1, 63) } else { (64, 127) };
            banks.push(KeyBank { key_lo: key, key_hi: key, vel_lo, vel_hi, root: key, sample: i as u16, ..Default::default() });
        }
        let len = waveform::file_len(&banks, &ids).unwrap();
        let mut buf = vec![0u8; len];
        waveform::build(&banks, &ids, &mut buf).unwrap();
        std::fs::write(folder.0.join("grand.owf"), &buf).unwrap();
    }

    let doc_path = folder.0.join("grand.json");
    let text = format!(
        r#"{{"format": "{}", "version": 1, "info": {{"id": "com.example.grand140", "name": "Grand 140 MiB"}}, "source": "sampled", "notes": {{"waveform": "grand.owf"}}}}"#,
        model::FORMAT
    );
    std::fs::write(&doc_path, text).unwrap();

    // Production `model::load` lifts the 128 MiB decoded PCM cap and keeps only ~250 ms preload heads in RAM.
    let (_, bank, _) = model::load(&doc_path, &model::NoResolver).unwrap();
    let bank = bank.unwrap();
    assert!(bank.has_streams(), "140 MiB model must stream sustain tails");
    let preload_bytes = bank.bytes();
    assert!(preload_bytes < 16 << 20, "expected only ~3.5 MiB of 250 ms preload heads, got {preload_bytes} bytes");

    // Preload cap still refuses models whose in-RAM preload heads exceed `max_preload_bytes`.
    let spec = model::NotesSpec { waveform: model::WaveformRef::Local("grand.owf".into()), pedal_down: false, soft: None };
    let err = model::load_samples_with_policy(&spec, &folder.0, &model::NoResolver, model::LoadPolicy { max_preload_bytes: 1 << 20, ..Default::default() })
        .err()
        .expect("should refuse model exceeding max_preload_bytes");
    assert!(err.contains("preloaded samples"), "{err}");

    // Load through full CLAP plugin, verify `oscairn.memory`, and play past the 250 ms head with zero audio-thread allocs.
    let mut r = Rig::new();
    let mem_before = unsafe {
        let m = r.h.extension::<sys::oscairn_plugin_memory>(sys::OSCAIRN_EXT_MEMORY).unwrap();
        let mut info = sys::oscairn_memory_t::default();
        assert!(m.estimate.unwrap()(r.h.plugin(), 48_000.0, 128, &mut info));
        info
    };
    let it = item("com.example.grand140", &"9".repeat(64), &doc_path);
    r.choose(MODEL_PICKER, model::FORMAT, Some(&it)).unwrap();
    let mem_after = unsafe {
        let m = r.h.extension::<sys::oscairn_plugin_memory>(sys::OSCAIRN_EXT_MEMORY).unwrap();
        let mut info = sys::oscairn_memory_t::default();
        assert!(m.estimate.unwrap()(r.h.plugin(), 48_000.0, 128, &mut info));
        info
    };
    assert_eq!(mem_after.asset_bytes, preload_bytes, "oscairn.memory asset_bytes must match preload RAM bytes");
    let expected_pool = oscairn_sample_playback::stream::pool_bytes_for(oscairn_sample_io::default_ring_budget(128, 256)) as u64;
    assert_eq!(
        mem_after.context_bytes,
        mem_before.context_bytes + expected_pool,
        "context_bytes must report exact pool_bytes_for(default_ring_budget(128, 256)) when streaming"
    );

    // Strike a note, wait for I/O thread to fill rings, and play 200 blocks (25,600 frames > 12,000-frame head) with no_alloc.
    let (p_head, _, _) = r.block(&[on(1, 60, 0.8)]);
    oscairn_sample_io::hooks::settle();
    let (p_mid, _, _) = r.blocks(100);
    oscairn_sample_io::hooks::settle();
    let (p_tail, _, _) = r.blocks(100);
    assert!(p_head > 0.01 && p_mid > 0.01 && p_tail > 0.01, "expected sustained audio across head and streamed tail: {p_head}, {p_mid}, {p_tail}");

    // Switch back to Oscairn while streaming notes play: zero audio-thread allocations.
    r.choose(MODEL_PICKER, model::FORMAT, None).unwrap();
    r.blocks(4);
    r.h.main_thread();
}

#[test]
fn stream_underrun_fades_out_cleanly_without_allocs() {
    let _guard = STREAM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let folder = Folder::new("stream-underrun");

    // 32,768-frame constant-amplitude sine wave (> 12,000-frame preload head).
    let sine: Vec<i16> = (0..32_768).map(|i| (0.7 * (std::f64::consts::TAU * 440.0 * i as f64 / 48_000.0).sin() * 28_000.0) as i16).collect();
    let ids = write_synthetic_pack(&folder.0.join("underrun.osp"), &[sine.clone(), sine]);
    write_synthetic_waveform(&folder.0.join("underrun.owf"), &ids);

    let spec = model::NotesSpec { waveform: model::WaveformRef::Local("underrun.owf".into()), pedal_down: false, soft: None };
    let (bank, _) = model::load_samples_with_policy(&spec, &folder.0, &model::NoResolver, model::LoadPolicy::default()).unwrap();
    assert!(bank.has_streams());

    let core_model = oscairn_piano_core::Model::oscairn();
    let mut eng = oscairn_piano_core::Engine::<oscairn_piano_core::AnySource>::new(oscairn_piano_core::prepare_any(
        &core_model,
        oscairn_piano_core::SourceKind::Sampled,
        Some(bank),
        48_000.0,
    ));
    let (streamer, streams) = oscairn_sample_io::Streamer::new().unwrap();
    eng.set_streams(Box::new(streams));

    // Stall the I/O thread so the ring is empty when playback crosses the 12,000-frame head.
    let _stall = StallGuard::on();
    let params = oscairn_piano_core::Params::default();
    let before = COUNT.with(Cell::get);
    eng.strike(69 - 12, 0.8, &params);
    // Release key so once the voice fades out on underrun, Engine reports note_end.
    eng.set_sustain(1.0, &params);
    eng.release(69 - 12, &params);

    let mut head_peak = 0.0f32;
    let mut tail_peak = 0.0f32;
    let mut ended_count = 0usize;
    let mut left = [0.0f32; 128];
    let mut right = [0.0f32; 128];
    for block in 0..450 {
        eng.render(&params, &mut left, &mut right, |_, _| ended_count += 1);
        if eng.take_stream_wake() {
            streamer.wake();
        }
        assert!(left.iter().chain(&right).all(|x| x.is_finite()));
        let blk_peak = left.iter().chain(&right).fold(0.0f32, |m, x| m.max(x.abs()));
        if block < 80 {
            head_peak = head_peak.max(blk_peak);
        } else if block >= 230 {
            tail_peak = tail_peak.max(blk_peak);
        }
    }
    let after = COUNT.with(Cell::get);
    assert_eq!(after, before, "streaming underrun path must not allocate on the audio thread");
    assert!(head_peak > 0.05, "expected audio during preloaded head, got {head_peak}");
    assert!(ended_count >= 1, "stalled streaming voice must fade out and end");
    assert!(tail_peak < 1.0e-5, "expected silence after underrun fade, got {tail_peak}");
    assert!(eng.is_silent(), "engine should reach idle silence after underrun fade");

    drop(eng);
    drop(streamer);
}

#[test]
fn high_polyphony_streaming_and_pool_exhaustion_are_clean() {
    let _guard = STREAM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let folder = Folder::new("high-polyphony-stream");

    // 64 samples * 49,152 frames (~1.02 s at 48 kHz, > 250 ms preload head) encoded with constant-subframe FLAC.
    let num_samples = 64usize;
    let blocks_per_sample = 48usize; // 48 * 1024 = 49,152 frames
    let frames_per_sample = (blocks_per_sample * 1024) as u32;
    let pack_path = folder.0.join("poly.osp");
    let ids = {
        use samplepack::pack::{self, IndexEntry, RecordParams, VerifyScratch, PAGE};
        let mut file = vec![0u8; PAGE];
        pack::write_pack_header(&mut file).unwrap();
        let mut vs = VerifyScratch::new();
        let mut entries = Vec::with_capacity(num_samples);
        let mut ids = Vec::with_capacity(num_samples);
        for i in 0..num_samples {
            let amp = 3000 + (i as i16) * 40;
            let (fd, tbl) = encode_constant_flac_blocks(blocks_per_sample, amp);
            let p = RecordParams {
                channels: 1,
                rate: 48_000,
                block_size: 1024,
                frames: frames_per_sample,
                window: 0,
                credit: "high polyphony test",
                frame_data: &fd,
                table: &tbl,
            };
            let len = pack::record_len(&p).unwrap();
            let offset = file.len() as u64;
            let mut rec = vec![0u8; len];
            let info = pack::write_record(&p, &mut vs, &mut rec).unwrap();
            file.extend_from_slice(&rec);
            entries.push(IndexEntry { id: info.id, offset, length: len as u64, preload: PAGE as u64 });
            ids.push(info.id);
        }
        let tlen = pack::trailer_len(entries.len()).unwrap();
        let toff = file.len() as u64;
        let mut trailer = vec![0u8; tlen];
        pack::write_trailer(&entries, toff, &mut trailer).unwrap();
        file.extend_from_slice(&trailer);
        std::fs::write(&pack_path, &file).unwrap();
        ids
    };
    {
        use samplepack::waveform::{self, KeyBank};
        let banks: Vec<KeyBank> = (0..num_samples)
            .map(|i| {
                let key = 21 + i as u8;
                KeyBank { key_lo: key, key_hi: key, vel_lo: 1, vel_hi: 127, root: key, sample: i as u16, ..Default::default() }
            })
            .collect();
        let len = waveform::file_len(&banks, &ids).unwrap();
        let mut buf = vec![0u8; len];
        waveform::build(&banks, &ids, &mut buf).unwrap();
        std::fs::write(folder.0.join("poly.owf"), &buf).unwrap();
    }

    let spec = model::NotesSpec { waveform: model::WaveformRef::Local("poly.owf".into()), pedal_down: false, soft: None };
    let (bank, _) = model::load_samples(&spec, &folder.0, &model::NoResolver).unwrap();
    assert!(bank.has_streams(), "long samples must stream per sample");

    let core_model = oscairn_piano_core::Model::oscairn();
    let mut eng = oscairn_piano_core::Engine::<oscairn_piano_core::AnySource>::new(oscairn_piano_core::prepare_any(
        &core_model,
        oscairn_piano_core::SourceKind::Sampled,
        Some(bank),
        48_000.0,
    ));
    let (streamer, streams) = oscairn_sample_io::Streamer::new().unwrap();
    eng.set_streams(Box::new(streams));

    let params = oscairn_piano_core::Params::default();
    let before = COUNT.with(Cell::get);
    eng.set_sustain(1.0, &params);
    // Strike 132 simultaneous voices (exceeding STREAMS = 128 by 4) across 64 keys.
    for i in 0..132 {
        let key = (21 - 12) + (i % num_samples);
        eng.strike(key, 0.5, &params);
        eng.release(key, &params);
    }
    assert_eq!(eng.stream_rings_stolen(), 4, "voices beyond STREAMS=128 should steal rings from oldest voices");

    // Render 4 blocks (~10.7 ms) so the 4 stolen voices finish their 3 ms fade and release their rings.
    let mut left = [0.0f32; 128];
    let mut right = [0.0f32; 128];
    let mut peak = 0.0f32;
    for _ in 0..4 {
        eng.render(&params, &mut left, &mut right, |_, _| {});
        if eng.take_stream_wake() {
            streamer.wake();
        }
    }
    assert_eq!(COUNT.with(Cell::get), before, "high-polyphony strike and ring stealing must not allocate on the audio thread");

    // Settle the I/O thread outside the audio-thread allocation check so the 4 freed rings become FREE
    // and all active rings stay filled deterministically without blocking on offline Condvar waits.
    oscairn_sample_io::hooks::settle();

    // Render 204 blocks (26,112 frames > 12,000-frame head) in 6-block batches (768 frames < RING_FRAMES - 2*1024 - MARGIN)
    // with zero audio-thread allocations and zero underruns.
    for _ in 0..34 {
        let b0 = COUNT.with(Cell::get);
        for _ in 0..6 {
            eng.render(&params, &mut left, &mut right, |_, _| {});
            if eng.take_stream_wake() {
                streamer.wake();
            }
            assert!(left.iter().chain(&right).all(|x| x.is_finite()));
            for &s in left.iter().chain(&right) {
                peak = peak.max(s.abs());
            }
        }
        assert_eq!(COUNT.with(Cell::get), b0, "high-polyphony streaming must not allocate on the audio thread");
        oscairn_sample_io::hooks::settle();
    }
    assert_eq!(eng.stream_underruns(), 0, "128-voice streaming must have zero underruns");
    assert_eq!(eng.stream_pool_exhausted(), 0, "all 4 ring-stealing voices must acquire freed rings without truncating");
    assert!(peak > 0.05);

    drop(eng);
    drop(streamer);
}

#[test]
fn ring_aware_voice_stealing_under_small_pool_is_clean_and_click_free() {
    let _guard = STREAM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let folder = Folder::new("small-pool-ring-steal");

    // 24 distinct smooth sine-wave samples, each 49,152 frames (~1.02 s at 48 kHz, > 250 ms preload head).
    let num_samples = 24usize;
    let frames_per_sample = 49_152u32;
    let pack_path = folder.0.join("steal24.osp");
    let ids = {
        use samplepack::pack::{self, IndexEntry, RecordParams, VerifyScratch, PAGE};
        let mut file = vec![0u8; PAGE];
        pack::write_pack_header(&mut file).unwrap();
        let mut vs = VerifyScratch::new();
        let mut entries = Vec::with_capacity(num_samples);
        let mut ids = Vec::with_capacity(num_samples);
        for i in 0..num_samples {
            let hz = 220.0 + (i as f64) * 20.0;
            let pcm: Vec<i16> = (0..frames_per_sample as usize).map(|n| ((std::f64::consts::TAU * hz * n as f64 / 48_000.0).sin() * 8_000.0) as i16).collect();
            let (fd, tbl) = encode_verbatim_flac(&pcm);
            let p = RecordParams {
                channels: 1,
                rate: 48_000,
                block_size: 256,
                frames: frames_per_sample,
                window: 0,
                credit: "ring steal integration test",
                frame_data: &fd,
                table: &tbl,
            };
            let len = pack::record_len(&p).unwrap();
            let offset = file.len() as u64;
            let mut rec = vec![0u8; len];
            let info = pack::write_record(&p, &mut vs, &mut rec).unwrap();
            file.extend_from_slice(&rec);
            entries.push(IndexEntry { id: info.id, offset, length: len as u64, preload: PAGE as u64 });
            ids.push(info.id);
        }
        let tlen = pack::trailer_len(entries.len()).unwrap();
        let toff = file.len() as u64;
        let mut trailer = vec![0u8; tlen];
        pack::write_trailer(&entries, toff, &mut trailer).unwrap();
        file.extend_from_slice(&trailer);
        std::fs::write(&pack_path, &file).unwrap();
        ids
    };
    {
        use samplepack::waveform::{self, KeyBank};
        let banks: Vec<KeyBank> = (0..num_samples)
            .map(|i| {
                let key = 36 + i as u8;
                KeyBank { key_lo: key, key_hi: key, vel_lo: 1, vel_hi: 127, root: key, sample: i as u16, ..Default::default() }
            })
            .collect();
        let len = waveform::file_len(&banks, &ids).unwrap();
        let mut buf = vec![0u8; len];
        waveform::build(&banks, &ids, &mut buf).unwrap();
        std::fs::write(folder.0.join("steal24.owf"), &buf).unwrap();
    }

    let spec = model::NotesSpec { waveform: model::WaveformRef::Local("steal24.owf".into()), pedal_down: false, soft: None };
    let (bank, _) = model::load_samples(&spec, &folder.0, &model::NoResolver).unwrap();
    assert!(bank.has_streams());

    let core_model = oscairn_piano_core::Model::oscairn();
    let mut eng = oscairn_piano_core::Engine::<oscairn_piano_core::AnySource>::new(oscairn_piano_core::prepare_any(
        &core_model,
        oscairn_piano_core::SourceKind::Sampled,
        Some(bank),
        48_000.0,
    ));
    // Small 16-ring pool for 24 notes.
    let (streamer, streams) = oscairn_sample_io::Streamer::with_capacity(16).unwrap();
    assert_eq!(streams.capacity(), 16);
    eng.set_streams(Box::new(streams));

    let params = oscairn_piano_core::Params { damper_noise_db: -60.0, pedal_noise_db: -60.0, ..oscairn_piano_core::Params::default() };
    let mut held_slots = [0usize; 8];
    let mut released_slots = [0usize; 8];
    let mut new_slots = [0usize; 8];
    let mut ended_slots = [false; oscairn_piano_core::MAX_POLYPHONY];

    let before = COUNT.with(Cell::get);

    // Strike 16 notes (fills all 16 rings): first 8 are held, next 8 are released (damping).
    for (idx, dst) in held_slots.iter_mut().enumerate() {
        *dst = eng.strike((36 - 12) + idx, 0.7, &params);
    }
    for (idx, dst) in released_slots.iter_mut().enumerate() {
        let key = (36 - 12) + 8 + idx;
        *dst = eng.strike(key, 0.5, &params);
        eng.release(key, &params);
    }

    let mut left = [0.0f32; 128];
    let mut right = [0.0f32; 128];
    // Render 20 blocks (~53 ms) so the 8 released notes are actively damping.
    for _ in 0..20 {
        eng.render(&params, &mut left, &mut right, |_, _| {});
        if eng.take_stream_wake() {
            streamer.wake();
        }
    }

    // Strike 8 new notes (total 24 > 16 rings): must steal the 8 releasing voices' rings, not the 8 held ones.
    for (idx, dst) in new_slots.iter_mut().enumerate() {
        *dst = eng.strike((36 - 12) + 16 + idx, 0.7, &params);
    }
    assert_eq!(eng.stream_rings_stolen(), 8, "8 new notes must steal 8 rings from the releasing voices");

    let mut max_step = 0.0f32;
    let mut prev_l = left[127];
    let mut prev_r = right[127];
    // Render 4 blocks (~10.7 ms) so the 8 stolen releasing voices finish their 3 ms fade smoothly.
    for _ in 0..4 {
        eng.render(&params, &mut left, &mut right, |slot, _| ended_slots[slot] = true);
        if eng.take_stream_wake() {
            streamer.wake();
        }
        for i in 0..128 {
            assert!(left[i].is_finite() && right[i].is_finite());
            max_step = max_step.max((left[i] - prev_l).abs()).max((right[i] - prev_r).abs());
            prev_l = left[i];
            prev_r = right[i];
        }
    }
    assert_eq!(COUNT.with(Cell::get), before, "ring-aware voice stealing must not allocate on the audio thread");

    // Wait for I/O thread to reclaim the 8 released rings (RELEASED -> FREE) outside the audio-thread alloc check.
    oscairn_sample_io::hooks::settle();

    // Render 228 more blocks (29,184 frames > 12,000-frame 250 ms preload head) in 6-block batches
    // (768 frames < RING_FRAMES - 1024 - 256 - MARGIN) so rings never approach MARGIN between settles.
    let mut tail_peak = 0.0f32;
    for batch in 0..38 {
        let b0 = COUNT.with(Cell::get);
        for sub in 0..6 {
            let blk = batch * 6 + sub;
            eng.render(&params, &mut left, &mut right, |slot, _| ended_slots[slot] = true);
            if eng.take_stream_wake() {
                streamer.wake();
            }
            for i in 0..128 {
                assert!(left[i].is_finite() && right[i].is_finite());
                max_step = max_step.max((left[i] - prev_l).abs()).max((right[i] - prev_r).abs());
                prev_l = left[i];
                prev_r = right[i];
                if blk >= 150 {
                    tail_peak = tail_peak.max(left[i].abs()).max(right[i].abs());
                }
            }
        }
        assert_eq!(COUNT.with(Cell::get), b0, "streaming after ring stealing must not allocate on the audio thread");
        oscairn_sample_io::hooks::settle();
    }

    assert_eq!(eng.stream_underruns(), 0, "zero underruns expected after ring stealing");
    assert_eq!(eng.stream_pool_exhausted(), 0, "zero head truncations expected when stealing succeeds");
    assert!(tail_peak > 0.05, "new and held voices must sustain cleanly past 250 ms head, got {tail_peak}");
    assert!(max_step < 0.25, "stealing and stream handoff must be click-free, max_step={max_step}");

    // Every one of the 8 released voices ended; none of the 8 held or 8 newly struck voices ended.
    for &s in &released_slots {
        assert!(ended_slots[s], "released voice slot {s} should have been stolen and ended");
    }
    for &s in held_slots.iter().chain(&new_slots) {
        assert!(!ended_slots[s], "held/new voice slot {s} should still be sustaining");
    }

    drop(eng);
    drop(streamer);
}

/// Encodes stereo 48 kHz 16-bit interleaved PCM into verbatim 1024-sample FLAC blocks (realistic disk I/O + CRC).
fn encode_verbatim_flac_stereo_1024(pcm: &[i16]) -> (Vec<u8>, Vec<u32>) {
    use samplepack::flac;
    let mut data = Vec::with_capacity(pcm.len() * 2 + (pcm.len() / 2048) * 16);
    let mut table = Vec::with_capacity(pcm.len() / 2048 + 1);
    table.push(0u32);
    for (idx, chunk) in pcm.chunks(1024 * 2).enumerate() {
        // 1024 samples (bcode=10), 48 kHz (rcode=10), independent stereo (ch=1), 16-bit (4).
        let mut frame = Vec::with_capacity(16 + chunk.len() * 2);
        frame.extend_from_slice(&[0xFF, 0xF8, (10 << 4) | 10, (1 << 4) | (4 << 1)]);
        let mut num = [0u8; 7];
        let nlen = flac::coded_number(idx as u32, &mut num);
        frame.extend_from_slice(&num[..nlen]);
        frame.push(flac::crc8(&frame));
        for ch in 0..2 {
            frame.push(0x02);
            for pair in chunk.chunks_exact(2) {
                frame.extend_from_slice(&pair[ch].to_be_bytes());
            }
        }
        let crc = flac::crc16(&frame);
        frame.extend_from_slice(&crc.to_be_bytes());
        data.extend_from_slice(&frame);
        table.push(data.len() as u32);
    }
    (data, table)
}

#[test]
#[ignore = "release-mode streaming & high-polyphony benchmark"]
fn bench_per_sample_streaming_and_high_polyphony() {
    use std::time::{Duration, Instant};

    let _guard = STREAM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let folder = Folder::new("bench-per-sample-stream");

    // 1. Build a realistic 64 MiB multi-sample stereo 48 kHz .osp piano bank:
    //    64 samples * 262,144 frames (5.46 s) * 2 ch * 2 bytes = 64.0 MiB decoded PCM.
    let num_samples = 64usize;
    let frames_per_sample = 262_144u32;
    let pack_path = folder.0.join("piano64m.osp");
    let ids = {
        use samplepack::pack::{self, IndexEntry, RecordParams, VerifyScratch, PAGE};
        let mut file = vec![0u8; PAGE];
        pack::write_pack_header(&mut file).unwrap();
        let mut vs = VerifyScratch::new();
        let mut entries = Vec::with_capacity(num_samples);
        let mut ids = Vec::with_capacity(num_samples);
        for i in 0..num_samples {
            let midi = 28 + i as u8;
            let hz = 440.0 * 2.0f64.powf((f64::from(midi) - 69.0) / 12.0);
            let mut pcm = Vec::with_capacity(frames_per_sample as usize * 2);
            for n in 0..frames_per_sample as usize {
                let t = n as f64 / 48_000.0;
                let env = (-t * 0.6).exp() * 8_000.0;
                let s1 = (std::f64::consts::TAU * hz * t).sin();
                let s2 = 0.35 * (std::f64::consts::TAU * 2.0 * hz * t).sin();
                let l = ((s1 + s2) * env) as i16;
                let r = ((s1 - 0.5 * s2) * env) as i16;
                pcm.push(l);
                pcm.push(r);
            }
            let (fd, tbl) = encode_verbatim_flac_stereo_1024(&pcm);
            let p = RecordParams {
                channels: 2,
                rate: 48_000,
                block_size: 1024,
                frames: frames_per_sample,
                window: 0,
                credit: "64 MiB benchmark",
                frame_data: &fd,
                table: &tbl,
            };
            let len = pack::record_len(&p).unwrap();
            let offset = file.len() as u64;
            let mut rec = vec![0u8; len];
            let info = pack::write_record(&p, &mut vs, &mut rec).unwrap();
            file.extend_from_slice(&rec);
            entries.push(IndexEntry { id: info.id, offset, length: len as u64, preload: PAGE as u64 });
            ids.push(info.id);
        }
        let tlen = pack::trailer_len(entries.len()).unwrap();
        let toff = file.len() as u64;
        let mut trailer = vec![0u8; tlen];
        pack::write_trailer(&entries, toff, &mut trailer).unwrap();
        file.extend_from_slice(&trailer);
        std::fs::write(&pack_path, &file).unwrap();
        ids
    };
    {
        use samplepack::waveform::{self, KeyBank};
        let banks: Vec<KeyBank> = (0..num_samples)
            .map(|i| {
                let key = 28 + i as u8;
                KeyBank { key_lo: key, key_hi: key, vel_lo: 1, vel_hi: 127, root: key, sample: i as u16, ..Default::default() }
            })
            .collect();
        let len = waveform::file_len(&banks, &ids).unwrap();
        let mut buf = vec![0u8; len];
        waveform::build(&banks, &ids, &mut buf).unwrap();
        std::fs::write(folder.0.join("piano64m.owf"), &buf).unwrap();
    }

    // 2. Build a short hybrid onset bank (88 keys * 8,192 frames (~171 ms) * stereo = ~2.75 MiB).
    let onset_dir = folder.0.join("onset");
    std::fs::create_dir_all(&onset_dir).unwrap();
    let onset_frames = 8_192u32;
    let onset_ids = {
        use samplepack::pack::{self, IndexEntry, RecordParams, VerifyScratch, PAGE};
        let mut file = vec![0u8; PAGE];
        pack::write_pack_header(&mut file).unwrap();
        let mut vs = VerifyScratch::new();
        let mut entries = Vec::with_capacity(88);
        let mut ids = Vec::with_capacity(88);
        for i in 0..88usize {
            let hz = 100.0 + i as f64 * 15.0;
            let mut pcm = Vec::with_capacity(onset_frames as usize * 2);
            for n in 0..onset_frames as usize {
                let t = n as f64 / 48_000.0;
                let env = (-t * 25.0).exp() * 14_000.0;
                let v = ((std::f64::consts::TAU * hz * t).sin() * env) as i16;
                pcm.push(v);
                pcm.push(v);
            }
            let (fd, tbl) = encode_verbatim_flac_stereo_1024(&pcm);
            let p = RecordParams {
                channels: 2,
                rate: 48_000,
                block_size: 1024,
                frames: onset_frames,
                window: 0,
                credit: "onset benchmark",
                frame_data: &fd,
                table: &tbl,
            };
            let len = pack::record_len(&p).unwrap();
            let offset = file.len() as u64;
            let mut rec = vec![0u8; len];
            let info = pack::write_record(&p, &mut vs, &mut rec).unwrap();
            file.extend_from_slice(&rec);
            entries.push(IndexEntry { id: info.id, offset, length: len as u64, preload: PAGE as u64 });
            ids.push(info.id);
        }
        let tlen = pack::trailer_len(entries.len()).unwrap();
        let toff = file.len() as u64;
        let mut trailer = vec![0u8; tlen];
        pack::write_trailer(&entries, toff, &mut trailer).unwrap();
        file.extend_from_slice(&trailer);
        std::fs::write(onset_dir.join("onset.osp"), &file).unwrap();
        ids
    };
    {
        use samplepack::waveform::{self, KeyBank};
        let banks: Vec<KeyBank> = (0..88usize)
            .map(|i| {
                let key = 21 + i as u8;
                KeyBank { key_lo: key, key_hi: key, vel_lo: 1, vel_hi: 127, root: key, sample: i as u16, ..Default::default() }
            })
            .collect();
        let len = waveform::file_len(&banks, &onset_ids).unwrap();
        let mut buf = vec![0u8; len];
        waveform::build(&banks, &onset_ids, &mut buf).unwrap();
        std::fs::write(onset_dir.join("onset.owf"), &buf).unwrap();
    }

    // --- Benchmark A: Load time & RAM footprint ---
    let spec64 = model::NotesSpec { waveform: model::WaveformRef::Local("piano64m.owf".into()), pedal_down: false, soft: None };
    let t0 = Instant::now();
    let (ram_bank, _) =
        model::load_samples_with_policy(&spec64, &folder.0, &model::NoResolver, model::LoadPolicy { whole: true, ..Default::default() }).unwrap();
    let ram_load_ms = t0.elapsed().as_secs_f64() * 1e3;
    let ram_bytes = ram_bank.bytes();
    drop(ram_bank);

    let t1 = Instant::now();
    let (stream_bank, _) = model::load_samples_with_policy(&spec64, &folder.0, &model::NoResolver, model::LoadPolicy::default()).unwrap();
    let stream_load_ms = t1.elapsed().as_secs_f64() * 1e3;
    let stream_bytes = stream_bank.bytes();

    let spec_onset = model::NotesSpec { waveform: model::WaveformRef::Local("onset.owf".into()), pedal_down: false, soft: None };
    let t2 = Instant::now();
    let (onset_bank, _) = model::load_samples_with_policy(&spec_onset, &onset_dir, &model::NoResolver, model::LoadPolicy::default()).unwrap();
    let onset_load_ms = t2.elapsed().as_secs_f64() * 1e3;
    let onset_bytes = onset_bank.bytes();
    let onset_streams = onset_bank.has_streams();

    eprintln!("\n=== BENCHMARK: LOAD TIME & RAM FOOTPRINT ===");
    eprintln!("64 MiB piano (old whole-RAM):       load={ram_load_ms:.2} ms, RAM={:.2} MiB", ram_bytes as f64 / (1024.0 * 1024.0));
    eprintln!(
        "64 MiB piano (per-sample stream):   load={stream_load_ms:.2} ms, RAM={:.2} MiB, has_streams={}",
        stream_bytes as f64 / (1024.0 * 1024.0),
        stream_bank.has_streams()
    );
    eprintln!(
        "Short hybrid onset (88x171ms):      load={onset_load_ms:.2} ms, RAM={:.2} MiB, has_streams={onset_streams}",
        onset_bytes as f64 / (1024.0 * 1024.0)
    );
    assert!(!onset_streams);
    assert!(stream_bank.has_streams());

    // --- Benchmark B & C: Audio-thread CPU + High-polyphony stress test (real-time 48 kHz pacing) ---
    eprintln!("\n=== BENCHMARK: AUDIO-THREAD CPU & HIGH-POLYPHONY STREAMING (48 kHz, 128-frame blocks, budget=2666.7 us) ===");
    let core_model = oscairn_piano_core::Model::oscairn();
    let params = oscairn_piano_core::Params::default();
    let block_dur = Duration::from_secs_f64(128.0 / 48_000.0);

    for &(label, voices, stride_blocks) in &[
        ("16-voice chord", 16usize, 0usize),
        ("64-voice glissando (sustain)", 64, 1),
        ("96-voice glissando (sustain)", 96, 1),
        ("128-voice glissando (sustain)", 128, 1),
        ("128-voice simultaneous burst", 128, 0),
        ("140-voice overflow (>128 rings)", 140, 1),
    ] {
        let mut eng = oscairn_piano_core::Engine::<oscairn_piano_core::AnySource>::new(oscairn_piano_core::prepare_any(
            &core_model,
            oscairn_piano_core::SourceKind::Sampled,
            Some(stream_bank.clone()),
            48_000.0,
        ));
        let (streamer, streams) = oscairn_sample_io::Streamer::new().unwrap();
        eng.set_streams(Box::new(streams));
        eng.set_sustain(1.0, &params);

        let total_blocks = 650usize; // ~1.73 s at 48 kHz (well past 250 ms head = block 94)
        let mut struck = 0usize;
        let mut block_us = Vec::with_capacity(total_blocks);
        let mut left = [0.0f32; 128];
        let mut right = [0.0f32; 128];
        let mut peak = 0.0f32;
        let mut max_delta = 0.0f32;
        let mut prev_l = 0.0f32;
        let mut prev_r = 0.0f32;
        let mut ended = 0usize;

        let start_wall = Instant::now();
        for blk in 0..total_blocks {
            if stride_blocks == 0 && blk == 0 {
                while struck < voices {
                    let key = (28 - 12) + (struck % num_samples);
                    eng.strike(key, 0.35, &params);
                    eng.release(key, &params);
                    struck += 1;
                }
            } else if stride_blocks > 0 && struck < voices && blk % stride_blocks == 0 {
                let key = (28 - 12) + (struck % num_samples);
                eng.strike(key, 0.35, &params);
                eng.release(key, &params);
                struck += 1;
            }

            let tb = Instant::now();
            eng.render(&params, &mut left, &mut right, |_, _| ended += 1);
            if eng.take_stream_wake() {
                streamer.wake();
            }
            let elapsed_us = tb.elapsed().as_secs_f64() * 1e6;
            // Record CPU once all voices are active and streaming (after block 120, past 250 ms head).
            if blk >= 120 {
                block_us.push(elapsed_us);
            }

            for i in 0..128 {
                assert!(left[i].is_finite() && right[i].is_finite());
                peak = peak.max(left[i].abs()).max(right[i].abs());
                if blk >= 120 {
                    max_delta = max_delta.max((left[i] - prev_l).abs()).max((right[i] - prev_r).abs());
                }
                prev_l = left[i];
                prev_r = right[i];
            }

            // Pace to real-time 48 kHz audio clock so the I/O thread experiences realistic deadlines.
            let target = start_wall + block_dur * (blk as u32 + 1);
            if let Some(rem) = target.checked_duration_since(Instant::now()) {
                std::thread::sleep(rem);
            }
        }

        block_us.sort_by(f64::total_cmp);
        let mean_us = block_us.iter().sum::<f64>() / block_us.len() as f64;
        let p99_us = block_us[(block_us.len() * 99 / 100).min(block_us.len() - 1)];
        let max_us = *block_us.last().unwrap();
        let underruns = eng.stream_underruns();
        let exhausted = eng.stream_pool_exhausted();
        eprintln!(
            "{label:32} | mean={mean_us:6.1} us | p99={p99_us:6.1} us | max={max_us:6.1} us | underruns={underruns} | pool_exhausted={exhausted} | ended={ended} | peak={peak:.3} | max_delta={max_delta:.4}"
        );

        drop(eng);
        drop(streamer);
    }
}

#[test]
fn corrupted_or_empty_id_state_is_rejected_without_clobbering_previous_choice() {
    let folder = Folder::new("corrupt-state");
    let small = folder.model("com.example.small");
    let mut r = Rig::new();
    r.choose(MODEL_PICKER, model::FORMAT, Some(&small)).unwrap();
    let expected = Some(("com.example.small".into(), "a".repeat(64)));
    assert_eq!(r.chosen(), expected);
    let valid_state = r.h.save().unwrap();
    let header_len = valid_state.iter().position(|&b| b == b'{').expect("saved state has JSON body");

    // Empty id in JSON body must be rejected and leave the previous choice intact.
    let mut empty_id = valid_state[..header_len].to_vec();
    empty_id.extend_from_slice(format!(r#"{{"picker":"{MODEL_PICKER}","type":"{}","id":"","sha256":"aaa"}}"#, model::FORMAT).as_bytes());
    assert!(!r.h.load(&empty_id), "empty id state should be rejected");
    assert_eq!(r.chosen(), expected);

    // Control characters in id must be rejected.
    let mut ctrl_id = valid_state[..header_len].to_vec();
    ctrl_id.extend_from_slice(format!(r#"{{"picker":"{MODEL_PICKER}","type":"{}","id":"bad\nid","sha256":"aaa"}}"#, model::FORMAT).as_bytes());
    assert!(!r.h.load(&ctrl_id), "control-char id state should be rejected");
    assert_eq!(r.chosen(), expected);

    // Oversized body must be rejected.
    let mut huge = valid_state[..header_len].to_vec();
    huge.extend(std::iter::repeat_n(b' ', 8192));
    huge.extend_from_slice(&valid_state[header_len..]);
    assert!(!r.h.load(&huge), "oversized state body should be rejected");
    assert_eq!(r.chosen(), expected);
}
