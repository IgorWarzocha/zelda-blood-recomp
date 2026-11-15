//! Address-free current output state, independent of the first draw's PSO.
use super::ColorState;
use crate::{Error, gpu::logical::Logical};
use ash::vk;

const ATTACHMENTS: usize = 8;

pub(super) fn blend_formats(logical: &Logical, colors: &[ColorState]) -> u8 {
    colors
        .iter()
        .take(ATTACHMENTS)
        .enumerate()
        .fold(0, |mask, (index, color)| {
            if color.format != vk::Format::UNDEFINED
                && logical
                    .formats
                    .format(color.format)
                    .optimal_tiling_features
                    .contains(vk::FormatFeatureFlags::COLOR_ATTACHMENT_BLEND)
            {
                mask | (1 << index)
            } else {
                mask
            }
        })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Blend {
    enabled: bool,
    factors: [vk::BlendFactor; 4],
    operations: [vk::BlendOp; 2],
    mask: vk::ColorComponentFlags,
}

impl From<vk::PipelineColorBlendAttachmentState> for Blend {
    fn from(value: vk::PipelineColorBlendAttachmentState) -> Self {
        Self {
            enabled: value.blend_enable != 0,
            factors: [
                value.src_color_blend_factor,
                value.dst_color_blend_factor,
                value.src_alpha_blend_factor,
                value.dst_alpha_blend_factor,
            ],
            operations: [value.color_blend_op, value.alpha_blend_op],
            mask: value.color_write_mask,
        }
    }
}

/// Exact blend equations, write masks and logic operation for this native draw.
/// Formats remain part of the executable key and must match at consumption.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeOutputState {
    count: usize,
    formats: [vk::Format; ATTACHMENTS],
    blends: [Blend; ATTACHMENTS],
    logic: Option<vk::LogicOp>,
}

impl NativeOutputState {
    pub fn new(colors: &[ColorState], logic_op: Option<vk::LogicOp>) -> Result<Self, Error> {
        if colors.len() > ATTACHMENTS
            || logic_op.is_some_and(|value| !(0..=15).contains(&value.as_raw()))
        {
            return Err(Error::Pipeline);
        }
        let mut state = Self {
            count: colors.len(),
            formats: [vk::Format::UNDEFINED; ATTACHMENTS],
            blends: [vk::PipelineColorBlendAttachmentState::default().into(); ATTACHMENTS],
            logic: logic_op,
        };
        for (index, color) in colors.iter().enumerate() {
            let blend = Blend::from(color.blend);
            if color.blend.blend_enable > 1
                || blend
                    .factors
                    .iter()
                    .any(|factor| !(0..=18).contains(&factor.as_raw()))
                || blend
                    .operations
                    .iter()
                    .any(|operation| !(0..=4).contains(&operation.as_raw()))
                || !vk::ColorComponentFlags::RGBA.contains(blend.mask)
            {
                return Err(Error::Pipeline);
            }
            state.formats[index] = color.format;
            state.blends[index] = blend;
        }
        Ok(state)
    }

    pub(in crate::gpu::game::graphics) fn validate(
        &self,
        logical: &Logical,
        formats: &[vk::Format],
        blend_formats: u8,
    ) -> Result<(), Error> {
        if formats != &self.formats[..self.count]
            || self.count > logical.limits.max_color_attachments as usize
        {
            return Err(Error::Pipeline);
        }
        if self.logic.is_some() && logical.core_features.logic_op == 0 {
            return Err(Error::Unsupported);
        }
        if logical.core_features.independent_blend == 0
            && self.blends[..self.count]
                .windows(2)
                .any(|pair| pair[0] != pair[1])
        {
            return Err(Error::Unsupported);
        }
        for (index, (format, blend)) in formats.iter().zip(&self.blends).enumerate() {
            let dual = blend.factors.iter().any(|factor| factor.as_raw() >= 15);
            if dual && logical.core_features.dual_src_blend == 0 {
                return Err(Error::Unsupported);
            }
            if *format == vk::Format::E5B9G9R9_UFLOAT_PACK32
                && !blend.mask.is_empty()
                && blend.mask != vk::ColorComponentFlags::RGBA
            {
                return Err(Error::Unsupported);
            }
            if *format == vk::Format::UNDEFINED || !blend.enabled {
                continue;
            }
            if blend_formats & (1 << index) == 0
                || (dual && index >= logical.limits.max_fragment_dual_src_attachments as usize)
            {
                return Err(Error::Unsupported);
            }
        }
        Ok(())
    }

    pub(in crate::gpu) fn len(&self) -> usize {
        self.count
    }

    pub(in crate::gpu) fn logic_op(&self) -> Option<vk::LogicOp> {
        self.logic
    }

    pub(in crate::gpu) fn enables(&self) -> [vk::Bool32; ATTACHMENTS] {
        self.blends.map(|blend| u32::from(blend.enabled))
    }

    pub(in crate::gpu) fn masks(&self) -> [vk::ColorComponentFlags; ATTACHMENTS] {
        self.blends.map(|blend| blend.mask)
    }

    pub(in crate::gpu) fn equations(&self) -> [vk::ColorBlendEquationEXT; ATTACHMENTS] {
        self.blends.map(|blend| vk::ColorBlendEquationEXT {
            src_color_blend_factor: blend.factors[0],
            dst_color_blend_factor: blend.factors[1],
            src_alpha_blend_factor: blend.factors[2],
            dst_alpha_blend_factor: blend.factors[3],
            color_blend_op: blend.operations[0],
            alpha_blend_op: blend.operations[1],
        })
    }
}
