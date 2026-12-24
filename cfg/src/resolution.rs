//! Output and scene resolution.
//!
//! OoT uses `oot_native1080` and does not grow the heap. TotK turns `output`
//! and `scene` on when the frame differs from the shipped sizes. A grown heap
//! stays off until [`Resolution::heapdef_served`], because this crate does not
//! serve RomFS during [`Resolution::init`].

use blood_ffi::cfg as zb;

use crate::error::{Error, Result};
use crate::patches::PatchTable;
use crate::settings::Settings;
use crate::text::parse_f64_full;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Extent {
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameSizes {
    pub output: Extent,
    pub scene: Extent,
}

/// OoT renderer parameters use integer pixels, unlike TotK's float page fields.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SceneParams {
    pub page: u64,
    pub offset: u32,
    pub width: u32,
    pub height: u32,
}

impl SceneParams {
    pub fn bytes(self) -> [u8; 8] {
        let mut bytes = [0; 8];
        bytes[..4].copy_from_slice(&self.width.to_le_bytes());
        bytes[4..].copy_from_slice(&self.height.to_le_bytes());
        bytes
    }
}

#[derive(Debug)]
pub struct Resolution {
    patches: crate::patches::PatchShared,
    ow: u32,
    oh: u32,
    sw: u32,
    sh: u32,
    scene_set: bool,
    oot: bool,
    on: bool,
    game_version: i32,
    shown_fov: i32,
    page_scene: [f32; 2],
    page_aspect: Option<f32>,
    page_fov: Option<f32>,
}

impl Resolution {
    pub const BASE_WIDTH: u32 = 1920;
    pub const BASE_HEIGHT: u32 = 1080;
    pub const SCENE_WIDTH: u32 = 1600;
    pub const SCENE_HEIGHT: u32 = 900;
    pub const SCENE_MAX: u32 = 4096;
    pub const DYNAMIC_TEXTURE_ALLOCATOR_KIB: u64 = 113_664;
    pub const FOV_MIN_PERCENT: i32 = 70;
    pub const FOV_MAX_PERCENT: i32 = 140;
    pub const ASPECT_TOLERANCE: f64 = 0.01;

    pub fn init(settings: &Settings, patches: &mut PatchTable) -> Result<Self> {
        Self::with_game_version(settings, patches, 0)
    }

    pub fn with_game_version(
        settings: &Settings,
        patches: &mut PatchTable,
        game_version: i32,
    ) -> Result<Self> {
        let oot = patches.id("oot_native1080")?.is_some();
        let decision = decide(settings, oot)?;
        let mut res = Self::from_decision(patches, decision, game_version);
        if res.oot {
            res.on = res.ow != 0;
            if let Some(set) = res.patches.id("oot_native1080") {
                res.patches.switch(set, res.on);
            }
            return Ok(res);
        }
        publish(&mut res);
        Ok(res)
    }

    pub fn oot_supported(patches: &PatchTable) -> Result<bool> {
        Ok(patches.id("oot_native1080")?.is_some())
    }

    /// Scene width and height at patch page +16. Version 143 divides by `width / 1920`.
    pub fn page_scene(&self) -> [f32; 2] {
        self.page_scene
    }

    /// Camera ratio at patch page +56 when the output is not 16:9.
    pub fn page_aspect(&self) -> Option<f32> {
        self.page_aspect
    }

    /// Field-of-view factor at patch page +60. `None` before the first change.
    pub fn page_fov(&self) -> Option<f32> {
        self.page_fov
    }

    pub fn wanted(&self) -> Result<Extent> {
        Ok(Extent {
            width: self.ow,
            height: self.oh,
        })
    }

    pub fn typed_scene_params(&self) -> Result<Option<SceneParams>> {
        if !self.oot || !self.on {
            return Ok(None);
        }
        Ok(Some(SceneParams {
            page: self.patches.page().ok_or(crate::Error::NoPatchPage)?,
            offset: crate::PatchPage::SCENE_SIZE as u32,
            width: self.sw,
            height: self.sh,
        }))
    }

    pub fn sizes(&self) -> Result<FrameSizes> {
        if self.oot {
            let extent = if self.on {
                Extent {
                    width: self.ow,
                    height: self.oh,
                }
            } else {
                Extent {
                    width: 0,
                    height: 0,
                }
            };
            return Ok(FrameSizes {
                output: extent,
                scene: Extent {
                    width: self.sw,
                    height: self.sh,
                },
            });
        }
        if self.on {
            return Ok(FrameSizes {
                output: Extent {
                    width: self.ow,
                    height: self.oh,
                },
                scene: Extent {
                    width: self.sw,
                    height: self.sh,
                },
            });
        }
        Ok(FrameSizes {
            output: Extent {
                width: Self::BASE_WIDTH,
                height: Self::BASE_HEIGHT,
            },
            scene: Extent {
                width: Self::SCENE_WIDTH,
                height: Self::SCENE_HEIGHT,
            },
        })
    }

    fn from_decision(patches: &PatchTable, decision: Decision, game_version: i32) -> Self {
        Self {
            patches: patches.shared(),
            ow: decision.ow,
            oh: decision.oh,
            sw: decision.sw,
            sh: decision.sh,
            scene_set: decision.scene_set,
            oot: decision.oot,
            on: false,
            game_version,
            shown_fov: 100,
            page_scene: [0.0, 0.0],
            page_aspect: None,
            page_fov: None,
        }
    }
}

struct Decision {
    pub ow: u32,
    pub oh: u32,
    pub sw: u32,
    pub sh: u32,
    pub scene_set: bool,
    pub oot: bool,
}

// TotK makes the chosen output even and caps the scaled scene at 4096.
// OoT accepts only game size or 1920x1080, then applies the FSR preset.
fn decide(settings: &Settings, oot: bool) -> Result<Decision> {
    if oot {
        let res_text = settings.value("TOTK_OUTPUT_RES")?;
        let preset = crate::FsrPreset::from_settings(settings)?;
        let d = zb::decide_oot(res_text.as_bytes(), preset.code()).map_err(|rc| match rc {
            -2 => Error::FsrOutput,
            _ => Error::OutputRes,
        })?;
        return Ok(Decision {
            ow: d.ow,
            oh: d.oh,
            sw: d.sw,
            sh: d.sh,
            scene_set: d.scene_set != 0,
            oot: d.oot != 0,
        });
    }
    let (ow, oh) = zb::parse_accepted_res(settings.value("TOTK_OUTPUT_RES")?.as_bytes())
        .unwrap_or((1920, 1080));
    let scale_text = settings.value("TOTK_RENDER_SCALE")?;
    let scale_pct = (scale_text != "game")
        .then(|| parse_f64_full(&scale_text))
        .flatten();
    let d = zb::decide_totk(ow, oh, scale_pct);
    Ok(Decision {
        ow: d.ow,
        oh: d.oh,
        sw: d.sw,
        sh: d.sh,
        scene_set: d.scene_set != 0,
        oot: false,
    })
}

fn bigger(ow: u32, oh: u32, scene_set: bool) -> bool {
    ow != 1920 || oh != 1080 || scene_set
}

// Publish output, scene and aspect via Blood resolution math.
// Version 143 stores the scene divided by output width / 1920.
fn publish(res: &mut Resolution) {
    if res.on || res.oot || !bigger(res.ow, res.oh, res.scene_set) {
        return;
    }
    let Some(output) = res.patches.id("output") else {
        return;
    };
    let Some(scene) = res.patches.id("scene") else {
        return;
    };
    let out = zb::publish_math(res.ow, res.oh, res.sw, res.sh, res.scene_set, res.game_version);
    res.page_scene = [out.scene_w, out.scene_h];
    res.patches.switch(output, out.output_on != 0);
    res.patches.switch(scene, out.scene_on != 0);
    res.on = true;
    if let Some(aspect) = res.patches.id("aspect") {
        if out.aspect_on != 0 {
            res.page_aspect = Some(out.aspect);
            res.patches.switch(aspect, true);
        } else {
            res.patches.switch(aspect, false);
        }
    }
}

// A ratio within 1% of 1920/1080 (including 1366x768) does not need aspect correction.
fn is_16x9(width: u32, height: u32) -> bool {
    zb::is_16x9(width, height)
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
