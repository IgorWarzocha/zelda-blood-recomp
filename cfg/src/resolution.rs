//! Output and scene resolution.
//!
//! OoT uses `oot_native1080` and does not grow the heap. TotK turns `output`
//! and `scene` on when the frame differs from the shipped sizes. A grown heap
//! stays off until [`Resolution::heapdef_served`], because this crate does not
//! serve RomFS during [`Resolution::init`].

use crate::error::{Error, Result};
use crate::heapdef;
use crate::patches::PatchTable;
use crate::settings::Settings;
use crate::text::{parse_f64_full, skip_space};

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
    heapdef_ok: bool,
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

    pub fn heap_extra_kib(&self) -> Result<u64> {
        Ok(extra_kib(
            self.oot,
            self.ow,
            self.oh,
            self.sw,
            self.sh,
            self.scene_set,
        ))
    }

    pub fn heap_extra_bytes(&self) -> Result<u64> {
        Ok(extra_bytes(self.heap_extra_kib()?))
    }

    pub fn rebuild_heapdef(&self, table: &[u8]) -> Result<Vec<u8>> {
        heapdef::rebuild(table, self.heap_extra_kib()?)
    }

    pub fn heapdef_served(&mut self) -> Result<()> {
        self.heapdef_ok = true;
        publish(self);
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
        let mut size = oot_size(&settings.value("TOTK_OUTPUT_RES")?)?;
        let preset = crate::FsrPreset::from_settings(settings)?;
        if preset.enabled() && size.ow != 1920 {
            return Err(Error::FsrOutput);
        }
        if size.ow != 0 {
            let scene = preset.scene();
            size.sw = scene.width;
            size.sh = scene.height;
            size.scene_set = preset.enabled();
        }
        return Ok(size);
    }
    let (ow, oh) = accepted(&settings.value("TOTK_OUTPUT_RES")?).unwrap_or((1920, 1080));
    let (k, mut scene_set) = scale(&settings.value("TOTK_RENDER_SCALE")?);
    let sw = f64::from(ow) * k;
    let sh = f64::from(oh) * k;
    let fit = 1.0_f64.min(4096.0 / sw).min(4096.0 / sh);
    if fit < 1.0 {
        scene_set = true;
    }
    Ok(Decision {
        ow,
        oh,
        sw: (sw * fit + 0.5) as u32,
        sh: (sh * fit + 0.5) as u32,
        scene_set,
        oot: false,
    })
}

fn oot_size(text: &str) -> Result<Decision> {
    if text == "game" {
        return Ok(Decision {
            ow: 0,
            oh: 0,
            sw: 0,
            sh: 0,
            scene_set: false,
            oot: true,
        });
    }
    if text != "1920x1080" {
        return Err(Error::OutputRes);
    }
    Ok(Decision {
        ow: 1920,
        oh: 1080,
        sw: 1920,
        sh: 1080,
        scene_set: false,
        oot: true,
    })
}

fn scale(text: &str) -> (f64, bool) {
    if text == "game" {
        return (5.0 / 6.0, false);
    }
    match parse_f64_full(text) {
        Some(pct) if (25.0..=400.0).contains(&pct) => (pct / 100.0, true),
        _ => (5.0 / 6.0, false),
    }
}

fn accepted(text: &str) -> Option<(u32, u32)> {
    let (rest, width) = take_u32(skip_space(text))?;
    let rest = rest.strip_prefix('x')?;
    let (rest, height) = take_u32(rest)?;
    if !rest.is_empty() {
        return None;
    }
    if (1280..=7680).contains(&width) && (720..=4320).contains(&height) {
        Some((width & !1, height & !1))
    } else {
        None
    }
}

fn take_u32(text: &str) -> Option<(&str, u32)> {
    let text = skip_space(text);
    let bytes = text.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_digit() {
        return None;
    }
    let mut n: u64 = 0;
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        n = n
            .saturating_mul(10)
            .saturating_add(u64::from(bytes[i] - b'0'));
        if n > u64::from(u32::MAX) {
            return None;
        }
        i += 1;
    }
    Some((&text[i..], n as u32))
}

fn bigger(ow: u32, oh: u32, scene_set: bool) -> bool {
    ow != 1920 || oh != 1080 || scene_set
}

// Grow from the shipped allocator by the excess output and scene pixel ratios,
// rounded up to a multiple of 1024 KiB.
fn extra_kib(oot: bool, ow: u32, oh: u32, sw: u32, sh: u32, scene_set: bool) -> u64 {
    if oot || !bigger(ow, oh, scene_set) {
        return 0;
    }
    let grow = ((f64::from(ow) * f64::from(oh)) / (1920.0 * 1080.0) - 1.0).max(0.0)
        + ((f64::from(sw) * f64::from(sh)) / (1600.0 * 900.0) - 1.0).max(0.0);
    if grow <= 0.0 {
        return 0;
    }
    let scaled = (113_664.0 * (1.0 + grow) / 1024.0).ceil() as u64;
    scaled.wrapping_mul(1024).wrapping_sub(113_664)
}

// Round the allocation to a 2 MiB boundary.
fn extra_bytes(kib: u64) -> u64 {
    ((kib << 10) + 0x1f_ffff) & !0x1f_ffff
}

// Publish output, scene and aspect only once any required heap growth is served.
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
fn is_16x9(width: u32, height: u32) -> bool {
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
