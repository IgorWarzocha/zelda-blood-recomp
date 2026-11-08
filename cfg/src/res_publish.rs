//! Turns the output, scene, and aspect sets on and records the page words.
//!
//! A frame that needs a grown HeapDef stays off until [`crate::Resolution::heapdef_served`].
//! Version 143 stores the scene divided by `output width / 1920`. Other versions
//! store the scene as decided and enable the scene set when the output is not
//! 1920x1080.

use crate::res_aspect::is_16x9;
use crate::res_heap::{bigger, extra_kib};
use crate::resolution::Resolution;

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
