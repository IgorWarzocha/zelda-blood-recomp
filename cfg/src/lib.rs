//! Settings, code-patch sets, the frame step, and output resolution.
//!
//! Behavior follows `runtime/cfg.c`, `runtime/patches.c`, `runtime/frame_rate.c`,
//! and `runtime/resolution.c`. Those files share the settings table and the patch
//! page, so they stay one crate. Guest memory and generated `patches.h` stay
//! with their owners: [`PatchTable::with_sets`] takes the table, and the caller
//! commits the page.

#![forbid(unsafe_code)]

mod byml;
mod error;
mod file_io;
mod frame_clock;
mod frame_limit;
mod frame_rate;
mod heapdef;
mod ini_line;
mod ini_parse;
mod ini_plan;
mod ini_write;
mod keys;
mod known;
mod lookup;
mod menu;
mod mutate;
mod patches;
mod profile;
mod res_aspect;
mod res_decide;
mod res_heap;
mod res_publish;
mod resolution;
mod sections;
mod settings;
mod state;
mod store;
mod text;

#[cfg(test)]
mod frame_checks;
#[cfg(test)]
mod patch_checks;
#[cfg(test)]
mod res_checks;
#[cfg(test)]
mod setting_checks;

pub use error::{Error, HeapDefError};
pub use frame_rate::{FrameLimit, FrameStep, WorldClock};
pub use patches::{ImageWord, PatchId, PatchPage, PatchSet, PatchTable};
pub use resolution::{Extent, FrameSizes, Resolution};
pub use settings::{
    ActiveSetting, Apply, DECK_DEFAULTS, DeviceProfile, ENV_ALIAS_PREFIX, ENV_PREFIX, MAX_ENTRIES,
    Section, SettingEntry, SettingMeta, Settings,
};

pub type Result<T> = error::Result<T>;
