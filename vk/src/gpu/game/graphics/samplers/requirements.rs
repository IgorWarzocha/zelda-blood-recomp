//! Immutable obligations for a sampler combined with an actual image view.
//! These describe capability requirements, never descriptor or byte authority.
use super::{SamplerOptions, vk};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SamplerViewRequirements {
    pub(super) custom_border: bool,
    pub(super) custom_stencil_mismatch: bool,
    pub(super) border_swizzle: bool,
    pub(super) minmax: bool,
    pub(super) depth_comparison: bool,
}

impl SamplerViewRequirements {
    pub fn new(options: SamplerOptions, border: vk::BorderColor) -> Self {
        Self {
            custom_border: options.custom_border.is_some(),
            custom_stencil_mismatch: options.custom_border.is_some_and(|p| p[0] != p[1]),
            border_swizzle: options.custom_border.is_some()
                || matches!(
                    border,
                    vk::BorderColor::FLOAT_OPAQUE_BLACK | vk::BorderColor::INT_OPAQUE_BLACK
                ),
            minmax: options.reduction != vk::SamplerReductionMode::WEIGHTED_AVERAGE,
            depth_comparison: false,
        }
    }

    /// The source operation, not the image's depth format, requests Dref.
    /// Ordinary sampling of the same depth view keeps its original admission.
    pub fn with_comparison(mut self, comparison: bool) -> Self {
        self.depth_comparison |= comparison;
        self
    }

    /// Each view check rejects on one of these obligations. OR therefore
    /// qualifies the same universal sampler/view set as checking every sampler.
    /// Only combine samplers that the original captured selection admits.
    pub fn union(self, other: Self) -> Self {
        Self {
            custom_border: self.custom_border || other.custom_border,
            custom_stencil_mismatch: self.custom_stencil_mismatch || other.custom_stencil_mismatch,
            border_swizzle: self.border_swizzle || other.border_swizzle,
            minmax: self.minmax || other.minmax,
            depth_comparison: self.depth_comparison || other.depth_comparison,
        }
    }

    pub fn is_empty(self) -> bool {
        self == Self::default()
    }
}
