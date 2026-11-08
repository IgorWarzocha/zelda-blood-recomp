//! Code-patch sets.
//!
//! The generator lifts both the original and the replacement at every patched
//! site. [`PatchTable::switch`] picks one when the site runs, so a set can change
//! at start and while the game runs. The set list, the environment switches, and
//! the page address come from generated `patches.h`. Without that table there
//! are no sets and every site runs the original.
//!
//! Probe modes never call [`PatchTable::init`]: every set stays off and the page
//! stays uncommitted.

use crate::settings::Settings;
use crate::{pending, Result};

/// Index into the generated set table. The C runtime uses `-1` when the name is absent.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct PatchId(u16);

impl PatchId {
    pub const fn from_index(index: u16) -> Self {
        Self(index)
    }

    pub const fn index(self) -> u16 {
        self.0
    }
}

/// One generated set (`RT_PATCH_SETS`). This crate does not embed that table.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PatchSet {
    pub name: &'static str,
    /// Name passed to [`crate::Settings::get`].
    pub env: &'static str,
    /// Generated default, used when the name has no menu row.
    pub default_on: bool,
}

/// Unconditional guest word installed before function discovery.
///
/// The loaded instruction must already equal `original`. The replacement is
/// written into the image, and a page that was readable is resealed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ImageWord {
    pub address: u64,
    pub original: u32,
    pub replacement: u32,
}

/// Layout of the 4 KiB page after `main`, inside the module window.
///
/// Guest code reaches it with one `adrp`. [`Self::FRAME_RATIO`] is `seconds * 30`
/// as `f32`, packed in the low half of one 64-bit word with [`Self::FRAME_SECONDS`]
/// in the high half. [`Self::FRAME_INTERVAL`] is `seconds * 60` as `f32`.
/// [`Self::SCENE_SIZE`] is two `f32`s, width then height. [`Self::OUTPUT_SIZE`] and
/// [`Self::SWAPCHAIN_SIZE`] pack width in the low 32 bits and height in the high
/// 32 bits. The host clears eight bytes at [`Self::RENDERER_OR_DISPLAY`]; the game
/// stores its renderer or display configuration there. [`Self::ASPECT`] is the
/// camera ratio as `f32` when the output is not 16:9. [`Self::FOV_FACTOR`] is the
/// field of view as `f32`, percent divided by 100.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PatchPage;

impl PatchPage {
    pub const BYTES: usize = 4096;
    pub const FRAME_RATIO: usize = 0;
    pub const FRAME_SECONDS: usize = 4;
    pub const FRAME_INTERVAL: usize = 8;
    pub const SCENE_SIZE: usize = 16;
    pub const OUTPUT_SIZE: usize = 32;
    pub const RENDERER_OR_DISPLAY: usize = 40;
    pub const SWAPCHAIN_SIZE: usize = 48;
    pub const ASPECT: usize = 56;
    pub const FOV_FACTOR: usize = 60;
}

/// Enabled flags for the generated sets.
///
/// Generated code reads a flag at every patched site. [`Self::switch`] publishes
/// it with a relaxed store.
#[derive(Debug)]
pub struct PatchTable {
    _private: (),
}

impl PatchTable {
    /// Checks image words, commits the page, and turns sets on from settings (`rt_patches_init`).
    ///
    /// A set with a menu row uses [`Settings::boolean`]. Any other set uses its
    /// environment value when that is non-empty (`"0"` is off) and otherwise
    /// [`PatchSet::default_on`].
    pub fn init(_settings: &Settings) -> Result<Self> {
        pending()
    }

    /// Index of `name`, or `Ok(None)` when this build has no such set (`rt_patch_set`).
    pub fn id(&self, _name: &str) -> Result<Option<PatchId>> {
        let _ = self;
        pending()
    }

    /// False when `id` is outside the table (`rt_patch_enabled`).
    pub fn enabled(&self, _id: PatchId) -> Result<bool> {
        let _ = self;
        pending()
    }

    /// Turns a set off. An id outside the table is ignored (`rt_patch_disable`).
    pub fn disable(&mut self, _id: PatchId) -> Result<()> {
        let _ = self;
        pending()
    }

    /// Turns a set on or off. An id outside the table is ignored (`rt_patch_switch`).
    pub fn switch(&mut self, _id: PatchId, _on: bool) -> Result<()> {
        let _ = self;
        pending()
    }

    /// Guest address of the committed page. `Ok(None)` when the build has no sets (`rt_patch_page`).
    ///
    /// Guest addresses currently equal host addresses.
    pub fn page(&self) -> Result<Option<u64>> {
        let _ = self;
        pending()
    }
}

#[cfg(test)]
mod tests {
    use super::PatchPage;

    #[test]
    fn slots_are_ordered_inside_the_page() {
        let slots = [
            PatchPage::FRAME_RATIO,
            PatchPage::FRAME_SECONDS,
            PatchPage::FRAME_INTERVAL,
            PatchPage::SCENE_SIZE,
            PatchPage::OUTPUT_SIZE,
            PatchPage::RENDERER_OR_DISPLAY,
            PatchPage::SWAPCHAIN_SIZE,
            PatchPage::ASPECT,
            PatchPage::FOV_FACTOR,
        ];
        for pair in slots.windows(2) {
            assert!(pair[0] < pair[1]);
        }
        assert_eq!(
            PatchPage::SWAPCHAIN_SIZE,
            PatchPage::RENDERER_OR_DISPLAY + 8
        );
        assert_eq!(PatchPage::FOV_FACTOR, PatchPage::ASPECT + 4);
        assert!(PatchPage::FOV_FACTOR + 4 <= PatchPage::BYTES);
    }
}
