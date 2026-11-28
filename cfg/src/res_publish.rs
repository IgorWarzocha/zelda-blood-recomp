//! Switches the output, scene, aspect, and FOV sets and records their page words.
//!
//! A frame that needs a grown HeapDef stays off until [`crate::Resolution::heapdef_served`].
//! Version 143 stores the scene divided by `output width / 1920`. Other versions
//! store the scene as decided and enable the scene set when the output is not
//! 1920x1080.

use crate::error::Result;
use crate::patches::PatchTable;
use crate::resolution::{Extent, Resolution, bigger, extra_kib};
use crate::settings::Settings;

pub(crate) fn publish(res: &mut Resolution) {
    if res.on || res.oot || !bigger(res.ow, res.oh, res.scene_set) {
        return;
    }
    let Some(output) = res.patches.id("output") else {
        return;
    };
    let Some(scene) = res.patches.id("scene") else {
        return;
    };
    if extra_kib(false, res.ow, res.oh, res.sw, res.sh, res.scene_set) != 0 && !res.heapdef_ok {
        return;
    }
    let v143 = res.game_version >= 143;
    let scale = if v143 {
        f64::from(res.ow) / 1920.0
    } else {
        1.0
    };
    res.page_scene = [
        (f64::from(res.sw) / scale) as f32,
        (f64::from(res.sh) / scale) as f32,
    ];
    let scene_on = res.scene_set || (!v143 && (res.ow != 1920 || res.oh != 1080));
    res.patches.switch(output, res.ow != 1920 || res.oh != 1080);
    res.patches.switch(scene, scene_on);
    res.on = true;
    publish_aspect(res);
}

fn publish_aspect(res: &mut Resolution) {
    let Some(aspect) = res.patches.id("aspect") else {
        return;
    };
    if is_16x9(res.ow, res.oh) {
        res.patches.switch(aspect, false);
        return;
    }
    res.page_aspect = Some((f64::from(res.ow) / f64::from(res.oh)) as f32);
    res.patches.switch(aspect, true);
}

// A ratio within 1% of 1920/1080 (including 1366x768) does not need aspect correction.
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
