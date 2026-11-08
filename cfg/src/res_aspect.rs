//! 16:9 test, the wide HUD overlay, and the live field of view.
//!
//! `is_16x9` accepts a ratio within 1% of 1920/1080, so 1366x768 counts. The
//! wide overlay also needs the `aspect` set. `TOTK_FOV` is a percent from 70
//! to 140. 100 leaves the `fov` set off.

use crate::error::Result;
use crate::patches::PatchTable;
use crate::resolution::{Extent, Resolution};
use crate::settings::Settings;

pub(crate) fn is_16x9(width: u32, height: u32) -> bool {
    if width == 0 || height == 0 {
        return false;
    }
    let rel = (f64::from(width) / f64::from(height)) / (1920.0 / 1080.0);
    (0.99..=1.01).contains(&rel)
}

impl Resolution {
    pub fn is_16x9(width: u32, height: u32) -> Result<bool> {
        Ok(is_16x9(width, height))
    }

    pub fn wants_wide_overlay(output: Extent, patches: &PatchTable) -> Result<bool> {
        Ok(!is_16x9(output.width, output.height) && patches.id("aspect")?.is_some())
    }

    pub fn fov_live(&mut self, settings: &Settings, patches: &mut PatchTable) -> Result<()> {
        let pct = settings.int("TOTK_FOV")?.clamp(70, 140);
        if pct == self.shown_fov {
            return Ok(());
        }
        self.shown_fov = pct;
        let Some(set) = patches.id("fov")? else {
            return Ok(());
        };
        self.page_fov = Some(pct as f32 / 100.0);
        patches.switch(set, pct != 100)?;
        Ok(())
    }
}
