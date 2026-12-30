// SPDX-License-Identifier: AGPL-3.0-or-later
//! Which model plays: the host's item picker (`oscairn.item-choice/draft-1`, RFC 0052), the installed models
//! (`oscairn.assets/draft-5`), and handing a model to the audio thread and back.
//!
//! The SDK at the pinned commit has no `oscairn.item-choice`, so the factory here hands out a copy of its `clap_plugin`
//! with that extension added. The SDK finds its instance through `plugin_data`, which the copy keeps, so all its
//! callbacks work on the copy as they are.
use crate::model::{self, AssetDep, SampleResolver};
use crate::plugin::Piano;
use oscairn_piano_core::{prepare_any, AnySource, Model, Prepared, SampleBank, SourceKind};
use oscairn_plugin::clap_sys::ext::state::{clap_host_state, CLAP_EXT_STATE};
use oscairn_plugin::clap_sys::factory::plugin_factory::{clap_plugin_factory, CLAP_PLUGIN_FACTORY_ID};
use oscairn_plugin::clap_sys::host::clap_host;
use oscairn_plugin::clap_sys::plugin::{clap_plugin, clap_plugin_descriptor};
use oscairn_plugin::sys;
use oscairn_plugin::{Class, Factory};
use oscairn_sample_io::{default_ring_budget, Found, Streamer};
use oscairn_sample_playback::Streams;
use std::cell::Cell;
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::ptr::{from_ref, null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard};

/// Stream ring pool budget for this platform (128 embedded / 256 desktop, honoring `OSCAIRN_MAX_STREAM_RINGS`).
pub(crate) fn ring_budget() -> usize {
    default_ring_budget(128, 256)
}

/// The `item-picker`'s id in `Layouts/piano.json`; part of the saved state.
pub const MODEL_PICKER: &str = "model";

type Tables = Prepared<AnySource>;
/// A `(Streamer, Streams)` pair handed from the main thread to the audio thread.
pub type StreamHandle = (Box<Streamer>, Box<Streams>);

/// An installed item, as a state names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub sha256: String,
}

/// What was chosen. `model` is what plays.
pub struct Chosen {
    /// None: the built-in Oscairn.
    pub item: Option<Item>,
    /// The item is not installed: Oscairn plays, and the state keeps naming the item.
    pub missing: bool,
    pub source: SourceKind,
    pub model: Model,
    pub samples: Option<SampleBank>,
    pub deps: Vec<AssetDep>,
}

impl Chosen {
    pub fn oscairn() -> Chosen {
        Chosen { item: None, missing: false, source: SourceKind::Modeled, model: Model::oscairn(), samples: None, deps: Vec::new() }
    }
}

/// Shared by the plugin and the host's main-thread calls about its model. The audio thread only touches `next` and
/// `old`, each a place for one prepared model.
pub struct Choice {
    host: *const clap_host,
    chosen: Mutex<Chosen>,
    /// The rate it is active at, as bits; 0 while it is not.
    rate: AtomicU64,
    next: AtomicPtr<Tables>,
    old: AtomicPtr<Tables>,
    /// True once a streaming pool has been created for this active session.
    streaming: AtomicBool,
    /// Allocated ring capacity of the active stream pool (0 while no pool is allocated).
    stream_rings: AtomicUsize,
    /// Pending stream pool and streamer created on the main thread when switching to a streaming model while active.
    next_streams: AtomicPtr<Streams>,
    next_streamer: AtomicPtr<Streamer>,
}

// SAFETY: `host` is only used by main-thread calls; the pointers are owned boxes, moved whole by atomic swaps.
unsafe impl Send for Choice {}
// SAFETY: as Send.
unsafe impl Sync for Choice {}

thread_local! {
    /// The Choice of the instance whose `init` runs on this thread, for `Piano::new` to take.
    static NEW: Cell<*const Choice> = const { Cell::new(null()) };
}

impl Choice {
    fn new(host: *const clap_host) -> Choice {
        let chosen = Mutex::new(Chosen::oscairn());
        Choice {
            host,
            chosen,
            rate: AtomicU64::new(0),
            next: AtomicPtr::new(null_mut()),
            old: AtomicPtr::new(null_mut()),
            streaming: AtomicBool::new(false),
            stream_rings: AtomicUsize::new(0),
            next_streams: AtomicPtr::new(null_mut()),
            next_streamer: AtomicPtr::new(null_mut()),
        }
    }
    /// The instance's Choice, inside `init`; its own outside.
    pub fn current() -> Arc<Choice> {
        let p = NEW.with(Cell::get);
        if p.is_null() {
            return Arc::new(Choice::new(null()));
        }
        // SAFETY: `init` below set it from the wrapper's live Arc, which this makes one more of.
        unsafe {
            Arc::increment_strong_count(p);
            Arc::from_raw(p)
        }
    }
    /// [main-thread]
    pub fn chosen(&self) -> MutexGuard<'_, Chosen> {
        self.chosen.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// [main-thread] Plays `chosen`: from the next block when active, else from the activation.
    pub fn choose(&self, chosen: Chosen) {
        let rate = f64::from_bits(self.rate.load(Relaxed));
        let needs_stream = chosen.samples.as_ref().is_some_and(SampleBank::has_streams);
        if rate > 0.0 && needs_stream && !self.streaming.load(Acquire) {
            let rings = ring_budget();
            if let Ok((streamer, streams)) = Streamer::with_capacity(rings) {
                self.stream_rings.store(streams.capacity(), Release);
                // Publish `next_streamer` before `next_streams` so `take_streamer` sees both atomically
                // without ever allocating or freeing a wrapper box on the audio thread.
                free_ptr(self.next_streamer.swap(Box::into_raw(Box::new(streamer)), AcqRel));
                free_ptr(self.next_streams.swap(Box::into_raw(Box::new(streams)), AcqRel));
                self.streaming.store(true, Release);
            }
        }
        let next = if rate > 0.0 { Box::into_raw(prepare_any(&chosen.model, chosen.source, chosen.samples.clone(), rate)) } else { null_mut() };
        *self.chosen() = chosen;
        free(self.next.swap(next, AcqRel));
        self.collect();
    }
    /// [main-thread] The chosen model for an instance about to play at `rate`, plus a streaming pool if needed.
    pub fn activate(&self, rate: f64) -> (Box<Tables>, Option<StreamHandle>) {
        self.deactivate();
        self.rate.store(rate.to_bits(), Relaxed);
        let c = self.chosen();
        let tables = prepare_any(&c.model, c.source, c.samples.clone(), rate);
        let streaming = if c.samples.as_ref().is_some_and(SampleBank::has_streams) {
            let rings = ring_budget();
            Streamer::with_capacity(rings).ok().map(|(streamer, streams)| {
                self.stream_rings.store(streams.capacity(), Release);
                self.streaming.store(true, Release);
                (Box::new(streamer), Box::new(streams))
            })
        } else {
            None
        };
        (tables, streaming)
    }
    /// [main-thread] Bytes of PCM sample buffers held by the chosen model.
    pub fn sample_bytes(&self) -> u64 {
        self.chosen().samples.as_ref().map_or(0, SampleBank::bytes)
    }
    /// [main-thread] True if this instance currently has or will need a stream ring pool.
    pub fn uses_streaming(&self) -> bool {
        self.streaming.load(Relaxed) || self.chosen().samples.as_ref().is_some_and(SampleBank::has_streams)
    }
    /// [main-thread] Stream ring capacity allocated (or budgeted on activation) for this instance, or 0 if not streaming.
    pub fn stream_rings(&self) -> usize {
        let active = self.stream_rings.load(Acquire);
        if active > 0 {
            active
        } else if self.uses_streaming() {
            ring_budget()
        } else {
            0
        }
    }
    /// [main-thread]
    pub fn deactivate(&self) {
        self.rate.store(0, Relaxed);
        self.streaming.store(false, Release);
        self.stream_rings.store(0, Release);
        free(self.next.swap(null_mut(), AcqRel));
        free_ptr(self.next_streams.swap(null_mut(), AcqRel));
        free_ptr(self.next_streamer.swap(null_mut(), AcqRel));
        self.collect();
    }
    /// [main-thread] Frees what the audio thread is done with.
    pub fn collect(&self) {
        free(self.old.swap(null_mut(), AcqRel));
    }
    /// [audio-thread] Pending stream pool and streamer created when switching to a streaming model while active.
    pub fn take_streamer(&self) -> Option<StreamHandle> {
        let streams = self.next_streams.swap(null_mut(), AcqRel);
        if streams.is_null() {
            return None;
        }
        let streamer = self.next_streamer.swap(null_mut(), AcqRel);
        if streamer.is_null() {
            // Return `streams` so the main thread frees it on `deactivate`, never on the audio thread.
            self.next_streams.store(streams, Release);
            return None;
        }
        // SAFETY: `choose` created both with `Box::into_raw` and published `next_streamer` before `next_streams`.
        Some(unsafe { (Box::from_raw(streamer), Box::from_raw(streams)) })
    }
    /// [audio-thread] A model to change to, once the last one given back was collected.
    pub fn take(&self) -> Option<Box<Tables>> {
        if !self.old.load(Acquire).is_null() {
            return None;
        }
        let p = self.next.swap(null_mut(), AcqRel);
        // SAFETY: `choose` made it with Box::into_raw, and the swap took it out of anyone else's reach.
        (!p.is_null()).then(|| unsafe { Box::from_raw(p) })
    }
    /// [audio-thread] Gives back the model a [`Choice::take`] replaced. `old` is empty: `take` saw it so, and only this
    /// call fills it.
    pub fn give_back(&self, tables: Box<Tables>) {
        self.old.store(Box::into_raw(tables), Release);
    }
    /// [main-thread] Chooses the installed item a state names (RFC 0052, "Which item a state gets"): the same id and
    /// contents, else the same contents, else the same id, else Oscairn. An item that cannot be read counts as missing.
    pub fn restore(&self, wanted: Item) {
        let installed = self.installed();
        let same = |i: &(Item, String), id: bool, sha: bool| (!id || i.0.id == wanted.id) && (!sha || i.0.sha256 == wanted.sha256);
        let found = [(true, true), (false, true), (true, false)].iter().find_map(|&(id, sha)| installed.iter().find(|i| same(i, id, sha)));
        self.choose(match found.and_then(|(item, path)| model::load(Path::new(path), self).ok().map(|loaded| (item, loaded))) {
            Some((item, (parsed, samples, deps))) => {
                Chosen { item: Some(item.clone()), missing: false, source: parsed.source, model: parsed.model, samples, deps }
            }
            None => Chosen { item: Some(wanted), missing: true, ..Chosen::oscairn() },
        });
    }
    /// The installed models this build reads, with their documents' paths, in the host's order.
    fn installed(&self) -> Vec<(Item, String)> {
        // SAFETY: the host's table for `oscairn.assets/draft-5`, on the main thread.
        let Some(assets) = (unsafe { extension::<sys::oscairn_host_assets>(self.host, sys::OSCAIRN_EXT_ASSETS) }) else { return Vec::new() };
        let (Some(count), Some(get), Ok(type_)) = (assets.item_count, assets.item_get, CString::new(model::FORMAT)) else { return Vec::new() };
        // SAFETY: as above; the type is NUL-terminated.
        let n = unsafe { count(self.host, type_.as_ptr(), model::VERSION) }.min(sys::OSCAIRN_ITEMS_MAX);
        (0..n)
            .filter_map(|i| {
                let mut item = sys::oscairn_item::default();
                // SAFETY: as above; `item` is the host's to fill.
                unsafe { get(self.host, i, &mut item) }.then(|| read_item(&item)).flatten()
            })
            .collect()
    }
    fn mark_dirty(&self) {
        // SAFETY: the host's table for `clap.state`, on the main thread.
        unsafe {
            if let Some(f) = extension::<clap_host_state>(self.host, CLAP_EXT_STATE.to_bytes_with_nul()).and_then(|s| s.mark_dirty) {
                f(self.host);
            }
        }
    }
}

impl SampleResolver for Choice {
    fn resolve_waveform(&self, hex_id: &str) -> Option<PathBuf> {
        // SAFETY: the host's table for `oscairn.assets`, on the main thread.
        let assets = unsafe {
            extension::<sys::oscairn_host_assets>(self.host, sys::OSCAIRN_EXT_ASSETS)
                .or_else(|| extension::<sys::oscairn_host_assets>(self.host, sys::OSCAIRN_EXT_ASSETS_DRAFT_4))
        }?;
        let resolve = assets.resolve?;
        let mut reference = sys::oscairn_asset_ref::default();
        // SAFETY: fixed-size arrays in `reference`.
        unsafe {
            write(&format!("waveform:{hex_id}"), reference.path.as_mut_ptr(), reference.path.len());
            write(hex_id, reference.sha256.as_mut_ptr(), reference.sha256.len());
        }
        let mut path = [0 as c_char; 4096];
        let mut message = [0 as c_char; 256];
        // SAFETY: host's `resolve` on the main thread with valid buffers.
        let ok = unsafe { resolve(self.host, &mut reference, path.as_mut_ptr(), path.len() as u32, message.as_mut_ptr(), message.len() as u32) };
        ok.then(|| text(&path).map(PathBuf::from)).flatten()
    }

    fn resolve_sample(&self, hex_id: &str, raw_id: &[u8; 32]) -> Result<Option<Found>, String> {
        // SAFETY: the host's table for `oscairn.assets`, on the main thread.
        let Some(assets) = (unsafe {
            extension::<sys::oscairn_host_assets>(self.host, sys::OSCAIRN_EXT_ASSETS)
                .or_else(|| extension::<sys::oscairn_host_assets>(self.host, sys::OSCAIRN_EXT_ASSETS_DRAFT_4))
        }) else {
            return Ok(None);
        };
        let Some(resolve_sample) = assets.resolve_sample else { return Ok(None) };
        let mut reference = sys::oscairn_asset_ref::default();
        // SAFETY: fixed-size arrays in `reference`.
        unsafe {
            write(&format!("sample:{hex_id}"), reference.path.as_mut_ptr(), reference.path.len());
            write(hex_id, reference.sha256.as_mut_ptr(), reference.sha256.len());
        }
        let mut path = [0 as c_char; 4096];
        let mut message = [0 as c_char; 256];
        let mut at = sys::oscairn_sample_location::default();
        // SAFETY: host's `resolve_sample` on the main thread with valid buffers.
        let ok = unsafe { resolve_sample(self.host, &reference, path.as_mut_ptr(), path.len() as u32, &mut at, message.as_mut_ptr(), message.len() as u32) };
        if !ok {
            return Ok(None);
        }
        let path = text(&path).ok_or("the host gave no sample path")?;
        Found::at(Path::new(&path), at.offset, raw_id, at.length, at.preload).map(Some)
    }
}

impl Drop for Choice {
    fn drop(&mut self) {
        self.deactivate();
    }
}

fn free(p: *mut Tables) {
    free_ptr(p);
}

fn free_ptr<T>(p: *mut T) {
    if !p.is_null() {
        // SAFETY: made with Box::into_raw, and swapped out of the place it was in, so no one else has it.
        drop(unsafe { Box::from_raw(p) });
    }
}

/// # Safety
/// `host` is null or the live host, on its main thread, and T the table it gives for `id`, a NUL-terminated name.
unsafe fn extension<'a, T>(host: *const clap_host, id: &[u8]) -> Option<&'a T> {
    // SAFETY: the caller's.
    unsafe { host.as_ref()?.get_extension?(host, id.as_ptr().cast()).cast::<T>().as_ref() }
}

/// A fixed C array's text, up to its NUL.
fn text(chars: &[c_char]) -> Option<String> {
    let bytes: Vec<u8> = chars.iter().map(|&c| c as u8).collect();
    CStr::from_bytes_until_nul(&bytes).ok()?.to_str().ok().map(str::to_owned)
}

fn read_item(item: &sys::oscairn_item) -> Option<(Item, String)> {
    let (id, sha256, path) = (text(&item.id)?, text(&item.sha256)?, text(&item.path)?);
    (!id.is_empty() && !path.is_empty()).then_some((Item { id, sha256 }, path))
}

/// Copies `from` with its NUL into `to`, cut to its size at a character.
///
/// # Safety
/// `to` is null or holds `size` bytes.
unsafe fn write(from: &str, to: *mut c_char, size: usize) {
    if to.is_null() || size == 0 {
        return;
    }
    let n = (0..=from.len().min(size - 1)).rev().find(|&n| from.is_char_boundary(n)).unwrap_or(0);
    // SAFETY: the caller's; n is less than size.
    unsafe {
        std::ptr::copy_nonoverlapping(from.as_ptr().cast(), to, n);
        *to.add(n) = 0;
    }
}

/// The SDK's plugin with the item choice. `raw` is first: the host's pointer to it is a pointer to this.
#[repr(C)]
struct Wrapped {
    raw: clap_plugin,
    inner: *const clap_plugin,
    choice: Arc<Choice>,
}

/// # Safety
/// `p` is a plugin [`create`] made, not yet destroyed.
unsafe fn wrapped<'a>(p: *const clap_plugin) -> &'a Wrapped {
    // SAFETY: the caller's.
    unsafe { &*p.cast::<Wrapped>() }
}

static SDK: Factory = Factory::new(&[Class::of::<Piano>()]);
static FACTORY: clap_plugin_factory =
    clap_plugin_factory { get_plugin_count: Some(count), get_plugin_descriptor: Some(descriptor), create_plugin: Some(create) };
static ITEM_CHOICE: sys::oscairn_plugin_item_choice = sys::oscairn_plugin_item_choice { set_item: Some(set_item), get_item: Some(get_item) };

pub unsafe extern "C" fn get_factory(id: *const c_char) -> *const c_void {
    // SAFETY: the host's NUL-terminated id.
    if unsafe { SDK.get(id) }.is_null() {
        null()
    } else {
        from_ref(&FACTORY).cast()
    }
}

fn sdk() -> &'static clap_plugin_factory {
    // SAFETY: the SDK's static table, which it has for this id.
    unsafe { &*SDK.get(CLAP_PLUGIN_FACTORY_ID.as_ptr()).cast() }
}

unsafe extern "C" fn count(_: *const clap_plugin_factory) -> u32 {
    // SAFETY: the SDK's own call and table.
    sdk().get_plugin_count.map_or(0, |f| unsafe { f(sdk()) })
}

unsafe extern "C" fn descriptor(_: *const clap_plugin_factory, index: u32) -> *const clap_plugin_descriptor {
    // SAFETY: as count.
    sdk().get_plugin_descriptor.map_or(null(), |f| unsafe { f(sdk(), index) })
}

unsafe extern "C" fn create(_: *const clap_plugin_factory, host: *const clap_host, id: *const c_char) -> *const clap_plugin {
    // SAFETY: as count, with the host's arguments.
    let inner = sdk().create_plugin.map_or(null(), |f| unsafe { f(sdk(), host, id) });
    // SAFETY: null or the plugin just made.
    let Some(&raw) = (unsafe { inner.as_ref() }) else { return null() };
    let raw = clap_plugin { init: Some(init), destroy: Some(destroy), get_extension: Some(get_extension), ..raw };
    Box::into_raw(Box::new(Wrapped { raw, inner, choice: Arc::new(Choice::new(host)) })).cast_const().cast()
}

unsafe extern "C" fn init(p: *const clap_plugin) -> bool {
    if p.is_null() {
        return false;
    }
    // SAFETY: the host passes back our plugin (the calls below likewise); the SDK's init, on its own plugin.
    unsafe {
        let w = wrapped(p);
        NEW.with(|new| new.set(Arc::as_ptr(&w.choice)));
        let ok = (*w.inner).init.is_some_and(|f| f(w.inner));
        NEW.with(|new| new.set(null()));
        ok
    }
}

unsafe extern "C" fn destroy(p: *const clap_plugin) {
    if p.is_null() {
        return;
    }
    // SAFETY: as init; called once, and `create` made both.
    unsafe {
        let w = Box::from_raw(p.cast_mut().cast::<Wrapped>());
        if let Some(f) = (*w.inner).destroy {
            f(w.inner);
        }
    }
}

unsafe extern "C" fn get_extension(p: *const clap_plugin, id: *const c_char) -> *const c_void {
    if p.is_null() {
        return null();
    }
    // SAFETY: as init; the host's NUL-terminated id.
    unsafe {
        if !id.is_null() && CStr::from_ptr(id).to_bytes_with_nul() == sys::OSCAIRN_EXT_ITEM_CHOICE {
            return from_ref(&ITEM_CHOICE).cast();
        }
        let inner = wrapped(p).inner;
        (*inner).get_extension.map_or(null(), |f| f(inner, id))
    }
}

/// # Safety
/// `s` is null or a NUL-terminated string.
unsafe fn is(s: *const c_char, text: &str) -> bool {
    // SAFETY: the caller's.
    !s.is_null() && unsafe { CStr::from_ptr(s) }.to_bytes() == text.as_bytes()
}

unsafe extern "C" fn set_item(
    p: *const clap_plugin,
    picker: *const c_char,
    type_: *const c_char,
    item: *const sys::oscairn_item,
    message: *mut c_char,
    capacity: u32,
) -> bool {
    if p.is_null() {
        return false;
    }
    // SAFETY: as init; the host's strings and item, for this call.
    let (choice, known, item) = unsafe { (&wrapped(p).choice, is(picker, MODEL_PICKER) && is(type_, model::FORMAT), item.as_ref()) };
    let chosen = || {
        if !known {
            return Err(format!("the piano has one picker, \"{MODEL_PICKER}\", for {}", model::FORMAT));
        }
        let Some(item) = item else { return Ok(Chosen::oscairn()) };
        let (item, path) = read_item(item).ok_or("the item has no id or path")?;
        let (parsed, samples, deps) = model::load(Path::new(&path), choice.as_ref())?;
        if parsed.id != item.id {
            return Err(format!("the model's id is {}, not {}", parsed.id, item.id));
        }
        Ok(Chosen { item: Some(item), missing: false, source: parsed.source, model: parsed.model, samples, deps })
    };
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(chosen)).unwrap_or_else(|_| Err("the model could not be read".into())) {
        Ok(chosen) => {
            choice.choose(chosen);
            choice.mark_dirty();
            true
        }
        Err(reason) => {
            // SAFETY: the host's buffer of `capacity` bytes.
            unsafe { write(&reason, message, capacity as usize) };
            false
        }
    }
}

unsafe extern "C" fn get_item(p: *const clap_plugin, picker: *const c_char, id: *mut c_char, sha256: *mut c_char) -> bool {
    if p.is_null() {
        return false;
    }
    // SAFETY: as set_item.
    let (choice, known) = unsafe { (&wrapped(p).choice, is(picker, MODEL_PICKER)) };
    let chosen = choice.chosen();
    match &chosen.item {
        Some(item) if known && !chosen.missing => {
            // SAFETY: the host's buffers, 65 bytes each (oscairn-clap's assets.h).
            unsafe {
                write(&item.id, id, 65);
                write(&item.sha256, sha256, 65);
            }
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    thread_local!(static INSTALLED: RefCell<Vec<sys::oscairn_item>> = const { RefCell::new(Vec::new()) });

    unsafe extern "C" fn item_count(_: *const clap_host, type_: *const c_char, max_version: u32) -> u32 {
        // SAFETY: the caller's NUL-terminated type.
        assert!(unsafe { is(type_, model::FORMAT) } && max_version == model::VERSION);
        INSTALLED.with_borrow(|i| i.len() as u32)
    }
    unsafe extern "C" fn item_get(_: *const clap_host, index: u32, to: *mut sys::oscairn_item) -> bool {
        // SAFETY: the caller's item.
        unsafe { *to = INSTALLED.with_borrow(|i| i[index as usize]) };
        true
    }
    unsafe extern "C" fn host_extension(_: *const clap_host, id: *const c_char) -> *const c_void {
        static ASSETS: sys::oscairn_host_assets = sys::oscairn_host_assets {
            resolve: None,
            library_root: None,
            create: None,
            resolve_sample: None,
            item_count: Some(item_count),
            item_get: Some(item_get),
        };
        // SAFETY: the caller's NUL-terminated id.
        if unsafe { CStr::from_ptr(id) }.to_bytes_with_nul() == sys::OSCAIRN_EXT_ASSETS {
            from_ref(&ASSETS).cast()
        } else {
            null()
        }
    }

    #[test]
    fn a_state_gets_the_same_item_then_the_same_contents_then_the_same_id() {
        let folder = std::env::temp_dir().join(format!("oscairn-piano-installed-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        // Models told apart by their knock.
        let install = |id: &str, sha256: &str, knock: i32| {
            let path = folder.join(format!("{knock}.json"));
            let text = format!(
                r#"{{"format": "{}", "version": 1, "info": {{"id": "{id}", "name": "N"}}, "source": "modeled", "hammer": {{"knock": {knock}}}}}"#,
                model::FORMAT
            );
            std::fs::write(&path, text).unwrap();
            let mut item = sys::oscairn_item::default();
            // SAFETY: the item's own arrays, with their sizes.
            unsafe {
                write(id, item.id.as_mut_ptr(), item.id.len());
                write(sha256, item.sha256.as_mut_ptr(), item.sha256.len());
                write(path.to_str().unwrap(), item.path.as_mut_ptr(), item.path.len());
            }
            INSTALLED.with_borrow_mut(|i| i.push(item));
        };
        install("a", "old", 1);
        install("b", "new", 2);
        install("a", "new", 3);
        install("broken", "x", 4);
        std::fs::write(folder.join("4.json"), "{").unwrap();

        let none = clap_host {
            clap_version: oscairn_plugin::CLAP_VERSION,
            host_data: null_mut(),
            name: null(),
            vendor: null(),
            url: null(),
            version: null(),
            get_extension: Some(host_extension),
            request_restart: None,
            request_process: None,
            request_callback: None,
        };
        let choice = Choice::new(&none);
        let get = |id: &str, sha256: &str| {
            choice.restore(Item { id: id.into(), sha256: sha256.into() });
            let c = choice.chosen();
            (c.missing, c.model.hammer.knock, c.item.clone().unwrap())
        };
        let item = |id: &str, sha256: &str| Item { id: id.into(), sha256: sha256.into() };
        assert_eq!(get("a", "new"), (false, 3.0, item("a", "new")));
        assert_eq!(get("c", "new"), (false, 2.0, item("b", "new")));
        assert_eq!(get("a", "gone"), (false, 1.0, item("a", "old")));
        assert_eq!(get("c", "gone"), (true, 0.0, item("c", "gone")));
        assert_eq!(get("broken", "x"), (true, 0.0, item("broken", "x")));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn ffi_callbacks_reject_null_plugin_pointer() {
        // SAFETY: testing explicit null-pointer guards in our CLAP FFI wrappers.
        unsafe {
            assert!(!init(null()));
            destroy(null());
            assert!(get_extension(null(), sys::OSCAIRN_EXT_ITEM_CHOICE.as_ptr().cast()).is_null());
            assert!(!set_item(null(), null(), null(), null(), null_mut(), 0));
            assert!(!get_item(null(), null(), null_mut(), null_mut()));
        }
    }
}
