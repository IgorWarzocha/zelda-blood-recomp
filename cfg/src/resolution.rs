//! Output and scene resolution.
//!
//! The C file adapts the MacNativeGames resolution patches (MIT). The game
//! composes the output (canvas, UI, and swapchain) and renders the scene into
//! a smaller or larger target. `output`, `scene`, `aspect`, `fov`, and
//! `oot_native1080` are patch sets. Sizes above the shipped frame grow
//! `DynamicTextureAllocatorMem` and `Graphics` by the same amount. The filesystem
//! owner serves that rewritten HeapDef; without it the sets stay off.
//!
//! OoT uses the native 1080p set instead of the TotK scene ratios. Its heap does
//! not grow. `TOTK_OUTPUT_RES` is `game` or `1920x1080` there.

use crate::patches::PatchTable;
use crate::settings::Settings;
use crate::{pending, Result};

/// Pixel size. Width and height are even once a TotK output is accepted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Extent {
    pub width: u32,
    pub height: u32,
}

/// Sizes the game is using.
///
/// Zero means OoT is still on the guest's own selection (`TOTK_OUTPUT_RES=game`
/// or the native set left off).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameSizes {
    pub output: Extent,
    pub scene: Extent,
}

/// Decided output and scene, plus whether the grown HeapDef was served.
#[derive(Debug)]
pub struct Resolution {
    _private: (),
}

impl Resolution {
    pub const BASE_WIDTH: u32 = 1920;
    pub const BASE_HEIGHT: u32 = 1080;
    pub const SCENE_WIDTH: u32 = 1600;
    pub const SCENE_HEIGHT: u32 = 900;
    /// Per side, for the scene after render scale.
    pub const SCENE_MAX: u32 = 4096;
    /// Shipped `DynamicTextureAllocatorMem`, in KiB.
    pub const DYNAMIC_TEXTURE_ALLOCATOR_KIB: u64 = 113_664;
    pub const FOV_MIN_PERCENT: i32 = 70;
    pub const FOV_MAX_PERCENT: i32 = 140;
    /// `is_16x9` accepts a ratio within this relative distance of 1920/1080.
    pub const ASPECT_TOLERANCE: f64 = 0.01;

    /// Selects OoT native 1080p, or the TotK output and scene sets (`res_init`).
    ///
    /// TotK accepts `TOTK_OUTPUT_RES` as `<width>x<height>` from 1280x720 through
    /// 7680x4320 and otherwise keeps 1920x1080. `TOTK_RENDER_SCALE=game` is 5/6
    /// of the output. A percentage from 25 through 400 replaces that. The scene
    /// is then clamped to [`Self::SCENE_MAX`] on each side.
    pub fn init(_settings: &Settings, _patches: &mut PatchTable) -> Result<Self> {
        pending()
    }

    /// This build has the `oot_native1080` set (`res_oot_supported`).
    pub fn oot_supported(_patches: &PatchTable) -> Result<bool> {
        pending()
    }

    /// Extra KiB for the texture heap. Zero for OoT and for a shipped-sized frame (`res_heap_extra_kib`).
    pub fn heap_extra_kib(&self) -> Result<u64> {
        let _ = self;
        pending()
    }

    /// [`Self::heap_extra_kib`] in bytes, rounded up to a 2 MiB boundary (`res_heap_extra_bytes`).
    pub fn heap_extra_bytes(&self) -> Result<u64> {
        let _ = self;
        pending()
    }

    /// Rewrites a zstd-compressed HeapDef and returns the new compressed table (`res_heapdef_build`).
    ///
    /// The table is BYML version 2 through 7, little endian. A format this crate
    /// does not know is a failure, and the caller then leaves the patch sets off.
    pub fn rebuild_heapdef(&self, _table: &[u8]) -> Result<Vec<u8>> {
        let _ = self;
        pending()
    }

    /// The filesystem owner served the grown HeapDef (`res_heapdef_served`).
    pub fn heapdef_served(&mut self) -> Result<()> {
        let _ = self;
        pending()
    }

    /// True when `width`/`height` is 16:9 within [`Self::ASPECT_TOLERANCE`] (`res_is_16x9`).
    pub fn is_16x9(_width: u32, _height: u32) -> Result<bool> {
        pending()
    }

    /// The output wants a wide HUD overlay: not 16:9, and this build has the `aspect` set (`res_wants_wide_overlay`).
    pub fn wants_wide_overlay(_output: Extent, _patches: &PatchTable) -> Result<bool> {
        pending()
    }

    /// Writes the field-of-view factor and switches the `fov` set (`res_fov_live`).
    ///
    /// `TOTK_FOV` is a percent of the game's own view, clamped to
    /// [`Self::FOV_MIN_PERCENT`] and [`Self::FOV_MAX_PERCENT`]. 100 leaves the set off.
    pub fn fov_live(&mut self, _settings: &Settings, _patches: &mut PatchTable) -> Result<()> {
        let _ = self;
        pending()
    }

    /// Decided output, including a size whose patch sets are still off (`res_wanted`).
    ///
    /// Zero is the OoT `game` selection.
    pub fn wanted(&self) -> Result<Extent> {
        let _ = self;
        pending()
    }

    /// Active output and scene (`res_sizes`).
    ///
    /// While the sets are off, TotK reports the shipped 1920x1080 and 1600x900.
    pub fn sizes(&self) -> Result<FrameSizes> {
        let _ = self;
        pending()
    }
}

#[cfg(test)]
mod tests {
    use super::Resolution;

    #[test]
    fn shipped_scene_is_five_sixths_of_1080p() {
        assert_eq!(Resolution::SCENE_WIDTH * 6, Resolution::BASE_WIDTH * 5);
        assert_eq!(Resolution::SCENE_HEIGHT * 6, Resolution::BASE_HEIGHT * 5);
        assert!(Resolution::FOV_MIN_PERCENT < 100 && 100 < Resolution::FOV_MAX_PERCENT);
        assert!(Resolution::ASPECT_TOLERANCE > 0.0);
    }
}
