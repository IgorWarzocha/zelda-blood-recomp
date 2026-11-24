//! Invocation-owned parameters of the core Vulkan dynamic raster declaration.
use crate::{Error, GpuCaps, graphics::GraphicsRecipe};
use ash::vk;

/// Exact operand words. Equality preserves signed zero and NaN payloads and
/// qualifies recorded state only, never an executable or a resource owner.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct RasterValues {
    line: u32,
    bias: [u32; 3],
    blend: [u32; 4],
    stencil: [[u32; 2]; 2],
    bounds: [u32; 2],
}

impl RasterValues {
    pub(crate) fn blend_constants(&self) -> [f32; 4] {
        self.blend.map(f32::from_bits)
    }

    pub fn new(
        line: f32,
        bias: [f32; 3],
        blend: [f32; 4],
        stencil_compare_reference: [[u32; 2]; 2],
        bounds: [f32; 2],
    ) -> Self {
        Self {
            line: line.to_bits(),
            bias: bias.map(f32::to_bits),
            blend: blend.map(f32::to_bits),
            stencil: stencil_compare_reference,
            bounds: bounds.map(f32::to_bits),
        }
    }
}

/// Enables stay with the executable. Stencil writes remain baked because the
/// original Output owner uses the exact write masks for attachment effects.
#[derive(Clone, Copy)]
pub(crate) struct RasterDeclaration {
    bias: bool,
    bounds: bool,
}

impl RasterDeclaration {
    pub(crate) fn new(recipe: &GraphicsRecipe<'_>) -> Self {
        Self {
            bias: recipe.raster.depth_bias.is_some(),
            bounds: recipe.depth_bounds.is_some(),
        }
    }

    pub(crate) fn check(&self, values: &RasterValues, caps: &GpuCaps) -> Result<(), Error> {
        if caps.core.wide_lines == 0 && f32::from_bits(values.line) != 1.0 {
            return Err(Error::Invalid("Vulkan wide lines not enabled"));
        }
        if self.bias && caps.core.depth_bias_clamp == 0 && f32::from_bits(values.bias[1]) != 0.0 {
            return Err(Error::Invalid("Vulkan depth bias clamp not enabled"));
        }
        if self.bounds {
            let [min, max] = values.bounds.map(f32::from_bits);
            if !(0.0..=1.0).contains(&min) || !(0.0..=1.0).contains(&max) || min > max {
                return Err(Error::Invalid("invalid Vulkan depth bounds"));
            }
        }
        Ok(())
    }

    pub(crate) fn encode(
        &self,
        values: &RasterValues,
        device: &ash::Device,
        command: vk::CommandBuffer,
        prior: Option<&RasterValues>,
    ) {
        // The caller lends prior only from the same pipeline in the current
        // uninterrupted native command buffer. Generated bodies lend no prior.
        unsafe {
            if prior.is_none_or(|p| p.line != values.line) {
                device.cmd_set_line_width(command, f32::from_bits(values.line));
            }
            if self.bias && prior.is_none_or(|p| p.bias != values.bias) {
                let [constant, clamp, slope] = values.bias.map(f32::from_bits);
                device.cmd_set_depth_bias(command, constant, clamp, slope);
            }
            if prior.is_none_or(|p| p.blend != values.blend) {
                device.cmd_set_blend_constants(command, &values.blend.map(f32::from_bits));
            }
            if self.bounds && prior.is_none_or(|p| p.bounds != values.bounds) {
                let [min, max] = values.bounds.map(f32::from_bits);
                device.cmd_set_depth_bounds(command, min, max);
            }
            for (face, flag) in [vk::StencilFaceFlags::FRONT, vk::StencilFaceFlags::BACK]
                .into_iter()
                .enumerate()
            {
                if prior.is_none_or(|p| p.stencil[face][0] != values.stencil[face][0]) {
                    device.cmd_set_stencil_compare_mask(command, flag, values.stencil[face][0]);
                }
                if prior.is_none_or(|p| p.stencil[face][1] != values.stencil[face][1]) {
                    device.cmd_set_stencil_reference(command, flag, values.stencil[face][1]);
                }
            }
        }
    }
}
