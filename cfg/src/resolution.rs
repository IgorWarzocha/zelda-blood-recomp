//! Output and scene resolution.
//!
//! OoT uses `oot_native1080` and does not grow the heap. TotK turns `output`
//! and `scene` on when the frame differs from the shipped sizes. A grown heap
//! stays off until [`Resolution::heapdef_served`], because this crate does not
//! serve RomFS during [`Resolution::init`].

use crate::error::Result;
use crate::heapdef;
use crate::patches::PatchTable;
use crate::res_decide::{self, Decision};
use crate::res_heap;
use crate::res_publish;
use crate::settings::Settings;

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
    pub(crate) patches: crate::patches::PatchShared,
    pub(crate) ow: u32,
    pub(crate) oh: u32,
    pub(crate) sw: u32,
    pub(crate) sh: u32,
    pub(crate) scene_set: bool,
    pub(crate) oot: bool,
    pub(crate) on: bool,
    pub(crate) heapdef_ok: bool,
    pub(crate) game_version: i32,
    pub(crate) shown_fov: i32,
    pub(crate) page_scene: [f32; 2],
    pub(crate) page_aspect: Option<f32>,
    pub(crate) page_fov: Option<f32>,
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
        let decision = res_decide::decide(settings, oot)?;
        let mut res = Self::from_decision(patches, decision, game_version);
        if res.oot {
            res.on = res.ow != 0;
            if let Some(set) = res.patches.id("oot_native1080") {
                res.patches.switch(set, res.on);
            }
            return Ok(res);
        }
        res_publish::publish(&mut res);
        Ok(res)
    }

    pub fn oot_supported(patches: &PatchTable) -> Result<bool> {
        Ok(patches.id("oot_native1080")?.is_some())
    }

    pub fn heap_extra_kib(&self) -> Result<u64> {
        Ok(res_heap::extra_kib(
            self.oot,
            self.ow,
            self.oh,
            self.sw,
            self.sh,
            self.scene_set,
        ))
    }

    pub fn heap_extra_bytes(&self) -> Result<u64> {
        Ok(res_heap::extra_bytes(self.heap_extra_kib()?))
    }

    pub fn rebuild_heapdef(&self, table: &[u8]) -> Result<Vec<u8>> {
        heapdef::rebuild(table, self.heap_extra_kib()?)
    }

    pub fn heapdef_served(&mut self) -> Result<()> {
        self.heapdef_ok = true;
        res_publish::publish(self);
        Ok(())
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
            heapdef_ok: false,
            game_version,
            shown_fov: 100,
            page_scene: [0.0, 0.0],
            page_aspect: None,
            page_fov: None,
        }
    }
}
