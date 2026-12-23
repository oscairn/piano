// SPDX-License-Identifier: AGPL-3.0-or-later
//! Oscairn Piano (`org.oscairn.piano`, oscairn/piano#1) as a CLAP plugin on the Oscairn plugin SDK: parameters, notes
//! and pedals, state, and the choice of model. The instrument itself is `oscairn-piano-core`.
mod choice;
mod denormals;
pub mod model;
mod params;
mod plugin;

pub use choice::MODEL_PICKER;
pub use params::{id, PARAMS};
pub use plugin::Piano;

use oscairn_plugin::clap_sys::entry::clap_plugin_entry;
use oscairn_plugin::Factory;

/// The CLAP entry point: the SDK's, with a factory that adds the item choice (see [`choice`]).
#[no_mangle]
#[allow(non_upper_case_globals)]
pub static clap_entry: clap_plugin_entry = clap_plugin_entry {
    clap_version: oscairn_plugin::CLAP_VERSION,
    init: Some(Factory::init),
    deinit: Some(Factory::deinit),
    get_factory: Some(choice::get_factory),
};
