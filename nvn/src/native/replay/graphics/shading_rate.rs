//! NVN palette lookup stays on the GPU; the guest image is not a KHR rate image.
use super::{Error, Executor, Runtime, state::Snapshot};
use crate::record::{AttachedTexture, BindShadingRateImage};
use vk::graphics::{self as g, api as v};

#[derive(Clone, Debug)]
pub(super) struct State {
    pub image: Option<BindShadingRateImage>,
    pub palettes: [u64; 16],
    pub viewport: bool,
}
impl Default for State {
    fn default() -> Self {
        Self {
            image: None,
            palettes: [0x5555_5555_5555_5555; 16],
            viewport: false,
        }
    }
}
impl Executor {
    pub(super) fn graphics_shading_rate(
        &mut self,
        runtime: &Runtime,
        state: &Snapshot,
    ) -> Result<Option<g::ShadingRateImage>, Error> {
        let Some(image) = state.shading_rate.image else {
            return Ok(None);
        };
        static REPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !REPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            eprintln!(
                "nvn: native shading-rate conversion uses NVIDIA 16x16 source cells; NVN-specific geometry still requires real-game validation"
            );
        }
        let palettes = &state.shading_rate.palettes;
        // Only viewport zero is implemented by the graphics replay. Shader table
        // selection is valid without a new shader ABI only when every selection
        // yields the same table, including disabled (full-rate) tables.
        if !state.shading_rate.viewport && palettes.iter().any(|p| *p != palettes[0]) {
            return Err(Error::Unsupported("NVN shader-selected distinct shading-rate palettes require VPRS shader output translation".into()));
        }
        let mut rates = [0; 16];
        for (i, rate) in rates.iter_mut().enumerate() {
            let nvn = (palettes[0] >> (i * 4)) & 15;
            *rate = match nvn {
                5 => 0,
                6 => 4,
                7 => 1,
                8 => 5,
                9 => 9,
                10 => 6,
                11 => 10,
                _ => {
                    return Err(Error::Unsupported(format!(
                        "NVN shading-rate palette entry {i} rate {nvn} needs zero/supersample invocations, not KHR coarse shading"
                    )));
                }
            };
        }
        runtime.pending_texture_write(image.texture.value())?;
        let mut attached = super::super::textures::attachment_write(AttachedTexture {
            serial: image.texture,
            view: image.view,
        });
        let view_desc = attached.view.as_mut().ok_or(Error::Argument)?;
        // Rate image lookup is unsigned scalar data, not a swizzled sampler.
        view_desc.set_swizzle = true;
        view_desc.swizzle = [2, 3, 4, 5];
        view_desc.set_target = true;
        view_desc.target = 1;
        let (view, format, _) = self.resolve_texture_view(runtime, attached, false, false)?;
        if format != v::Format::R8_UINT {
            return Err(Error::Unsupported(format!(
                "NVN shading-rate image must be R8_UINT, got {format:?}"
            )));
        }
        Ok(Some(g::ShadingRateImage {
            view,
            rates,
            flip_y: !self.window_origin_upper,
        }))
    }
}
