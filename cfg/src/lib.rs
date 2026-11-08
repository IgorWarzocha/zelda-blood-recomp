//! Settings, code-patch sets, the frame step, and output resolution.
//!
//! Types and stubs for `runtime/cfg.c`, `runtime/patches.c`, `runtime/frame_rate.c`,
//! and `runtime/resolution.c`. Those files share the settings table and the patch
//! page, so they stay one crate. Bodies are unimplemented.

#![forbid(unsafe_code)]

mod frame_rate;
mod patches;
mod resolution;
mod settings;

pub use frame_rate::{FrameLimit, FrameStep, WorldClock};
pub use patches::{ImageWord, PatchId, PatchPage, PatchSet, PatchTable};
pub use resolution::{Extent, FrameSizes, Resolution};
pub use settings::{
    ActiveSetting, Apply, DeviceProfile, Section, SettingEntry, SettingMeta, Settings,
    DECK_DEFAULTS, ENV_ALIAS_PREFIX, ENV_PREFIX, MAX_ENTRIES,
};

pub type Result<T> = std::result::Result<T, Error>;

/// Failure from a configuration call. The scaffold has no file or guest path yet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// The call is declared and does not read settings or the patch page.
    Unimplemented,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Unimplemented => write!(f, "configuration call is not implemented"),
        }
    }
}

impl std::error::Error for Error {}

pub(crate) fn pending<T>() -> Result<T> {
    Err(Error::Unimplemented)
}
