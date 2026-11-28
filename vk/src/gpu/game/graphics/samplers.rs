//! Typed sampler extension state and its one native physical lifetime.
use super::{HeapDescriptor, RetainedDevice};
use crate::{Error, gpu::game::submission::DeviceLifetime};
use ash::vk;
use std::sync::Arc;
mod border;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SamplerOptions {
    pub reduction: vk::SamplerReductionMode,
    /// Raw IEEE float or integer words, interpreted by the base border enum.
    pub custom_border: Option<[u32; 4]>,
}
impl Default for SamplerOptions {
    fn default() -> Self {
        Self {
            reduction: vk::SamplerReductionMode::WEIGHTED_AVERAGE,
            custom_border: None,
        }
    }
}

/// Immutable capability obligations for a sampler combined with an actual
/// image view; never descriptor or byte authority.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SamplerViewRequirements {
    custom_border: bool,
    custom_stencil_mismatch: bool,
    border_swizzle: bool,
    minmax: bool,
    depth_comparison: bool,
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

/// Canonical scalar state qualified on one enabled logical device. No pNext loan.
pub struct QualifiedSampler {
    owner: u64,
    info: vk::SamplerCreateInfo<'static>,
    options: SamplerOptions,
}
impl QualifiedSampler {
    pub fn info(&self) -> &vk::SamplerCreateInfo<'static> {
        &self.info
    }
    pub fn options(&self) -> SamplerOptions {
        self.options
    }

    fn with_chain<R>(
        &self,
        index: Option<u32>,
        use_info: impl FnOnce(&vk::SamplerCreateInfo<'_>) -> R,
    ) -> R {
        let mut reduction =
            vk::SamplerReductionModeCreateInfo::default().reduction_mode(self.options.reduction);
        let mut color = vk::SamplerCustomBorderColorCreateInfoEXT::default()
            .custom_border_color(vk::ClearColorValue {
                uint32: self.options.custom_border.unwrap_or_default(),
            })
            .format(vk::Format::UNDEFINED);
        let mut slot = border::Index::new(index.unwrap_or_default());
        let mut info = self.info;
        if self.options.reduction != vk::SamplerReductionMode::WEIGHTED_AVERAGE {
            info = info.push_next(&mut reduction);
        }
        if self.options.custom_border.is_some() {
            info = info.push_next(&mut color);
        }
        if index.is_some() {
            info = info.push_next(&mut slot);
        }
        use_info(&info)
    }
}

/// Both descriptor APIs borrow the same custom-border registration and parameters.
pub struct RetainedSampler {
    handle: vk::Sampler,
    heap: Option<HeapDescriptor>,
    _border: Option<border::Lease>,
    owner: Arc<DeviceLifetime>,
}
impl RetainedSampler {
    pub fn handle(&self) -> vk::Sampler {
        self.handle
    }
    pub fn heap(&self) -> Option<&HeapDescriptor> {
        self.heap.as_ref()
    }
}
impl Drop for RetainedSampler {
    fn drop(&mut self) {
        unsafe { self.owner.logical.device.destroy_sampler(self.handle, None) };
        // The border lease is released only after this handle and all consumers retire.
    }
}

fn decline(reason: &str) -> Error {
    eprintln!("vk: native sampler capability declined: {reason}");
    Error::Unsupported
}

impl RetainedDevice {
    /// Qualify a guest sampler on the enabled device before keying or encoding it.
    pub fn sampler_spec<'a>(
        &self,
        spec: &vk::SamplerCreateInfo<'a>,
    ) -> Result<vk::SamplerCreateInfo<'a>, Error> {
        self.owner
            .logical
            .sampler_spec_with_options(spec, SamplerOptions::default())
    }

    pub fn qualify_sampler(
        &self,
        guest: &vk::SamplerCreateInfo<'_>,
        options: SamplerOptions,
    ) -> Result<QualifiedSampler, Error> {
        let caps = &self.caps.samplers;
        let custom = matches!(
            guest.border_color,
            vk::BorderColor::FLOAT_CUSTOM_EXT | vk::BorderColor::INT_CUSTOM_EXT
        );
        if custom != options.custom_border.is_some() {
            return Err(decline("custom border enum and raw words disagree"));
        }
        if custom && !(caps.custom_border_color && caps.custom_border_without_format) {
            return Err(decline(
                "format-independent custom border colors are not enabled",
            ));
        }
        if !matches!(
            options.reduction,
            vk::SamplerReductionMode::WEIGHTED_AVERAGE
                | vk::SamplerReductionMode::MIN
                | vk::SamplerReductionMode::MAX
        ) {
            return Err(decline("unknown reduction mode"));
        }
        if options.reduction != vk::SamplerReductionMode::WEIGHTED_AVERAGE {
            if !caps.minmax {
                return Err(decline("samplerFilterMinmax is not enabled"));
            }
            if guest.compare_enable != 0 {
                return Err(decline(
                    "Vulkan depth comparison requires weighted-average reduction",
                ));
            }
        }
        let info = self
            .owner
            .logical
            .sampler_spec_with_options(guest, options)?;
        // Rebuild only once at admission, without retaining caller-owned extension pointers.
        let info = vk::SamplerCreateInfo::default()
            .flags(info.flags)
            .mag_filter(info.mag_filter)
            .min_filter(info.min_filter)
            .mipmap_mode(info.mipmap_mode)
            .address_mode_u(info.address_mode_u)
            .address_mode_v(info.address_mode_v)
            .address_mode_w(info.address_mode_w)
            .mip_lod_bias(info.mip_lod_bias)
            .anisotropy_enable(info.anisotropy_enable != 0)
            .max_anisotropy(info.max_anisotropy)
            .compare_enable(info.compare_enable != 0)
            .compare_op(info.compare_op)
            .min_lod(info.min_lod)
            .max_lod(info.max_lod)
            .border_color(info.border_color)
            .unnormalized_coordinates(info.unnormalized_coordinates != 0);
        Ok(QualifiedSampler {
            owner: self.trace_owner(),
            info,
            options,
        })
    }

    pub fn create_qualified_sampler(
        &self,
        spec: &QualifiedSampler,
    ) -> Result<RetainedSampler, Error> {
        if spec.owner != self.trace_owner() {
            return Err(Error::Phase);
        }
        let border = spec
            .options
            .custom_border
            .map(|words| border::Lease::new(self, words))
            .transpose()?;
        let (handle, heap) =
            spec.with_chain(border.as_ref().and_then(border::Lease::index), |info| {
                let handle =
                    unsafe { self.device().create_sampler(info, None) }.map_err(|error| {
                        eprintln!("vk: native sampler creation failed: {error:?}");
                        Error::Unsupported
                    })?;
                let heap = if self.graphics_descriptor_heap() {
                    match unsafe { self.encode_heap_sampler(info) } {
                        Ok(heap) => Some(heap),
                        Err(error) => {
                            unsafe { self.device().destroy_sampler(handle, None) };
                            return Err(error);
                        }
                    }
                } else {
                    None
                };
                Ok((handle, heap))
            })?;
        Ok(RetainedSampler {
            handle,
            heap,
            _border: border,
            owner: self.owner.clone(),
        })
    }

    /// Qualify an actual sampled view before using newly admitted sampler modes.
    pub fn sampler_view_supported(
        &self,
        requirements: SamplerViewRequirements,
        format: vk::Format,
        aspects: vk::ImageAspectFlags,
        swizzled: bool,
        stages: vk::ShaderStageFlags,
    ) -> Result<(), Error> {
        if requirements.depth_comparison
            && (aspects != vk::ImageAspectFlags::DEPTH
                || !self
                    .owner
                    .logical
                    .formats
                    .optimal_features2(format)
                    .contains(vk::FormatFeatureFlags2::SAMPLED_IMAGE_DEPTH_COMPARISON))
        {
            return Err(decline(
                "sampled depth view format does not support depth comparison",
            ));
        }
        if requirements.custom_border {
            if aspects.contains(vk::ImageAspectFlags::STENCIL)
                && requirements.custom_stencil_mismatch
            {
                return Err(decline(
                    "stencil custom border needs matching R/G words or a format-specific sampler",
                ));
            }
            if stages.contains(vk::ShaderStageFlags::TASK_EXT) {
                return Err(decline(
                    "custom border colors have no portable task-shader guarantee",
                ));
            }
            if matches!(
                format,
                vk::Format::B4G4R4A4_UNORM_PACK16
                    | vk::Format::B5G6R5_UNORM_PACK16
                    | vk::Format::A1B5G5R5_UNORM_PACK16_KHR
                    | vk::Format::B5G5R5A1_UNORM_PACK16
            ) {
                return Err(decline(
                    "this packed view requires a format-specific custom border sampler",
                ));
            }
        }
        if swizzled && !self.caps.samplers.border_swizzle_from_image && requirements.border_swizzle
        {
            return Err(decline("border image-component swizzle is not enabled"));
        }
        if requirements.minmax {
            if aspects.contains(vk::ImageAspectFlags::STENCIL) {
                return Err(decline(
                    "min/max filtering is not supported on stencil views",
                ));
            }
            if !self
                .owner
                .logical
                .formats
                .format(format)
                .optimal_tiling_features
                .contains(vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_MINMAX)
            {
                return Err(decline(
                    "sampled view format does not support min/max filtering",
                ));
            }
            if !self.caps.samplers.minmax_component_mapping {
                return Err(decline(
                    "min/max filtering does not define all sampled components",
                ));
            }
        }
        Ok(())
    }
}

impl crate::gpu::logical::Logical {
    pub(in crate::gpu) fn sampler_spec_with_options<'a>(
        &self,
        spec: &vk::SamplerCreateInfo<'a>,
        options: SamplerOptions,
    ) -> Result<vk::SamplerCreateInfo<'a>, Error> {
        if !spec.p_next.is_null() || !spec.flags.is_empty() {
            return Err(Error::Unsupported);
        }
        if !self.sampler_mirror_clamp_to_edge
            && [
                spec.address_mode_u,
                spec.address_mode_v,
                spec.address_mode_w,
            ]
            .contains(&vk::SamplerAddressMode::MIRROR_CLAMP_TO_EDGE)
        {
            return Err(Error::Unsupported);
        }
        let limits = &self.limits;
        if ![
            spec.mip_lod_bias,
            spec.min_lod,
            spec.max_lod,
            spec.max_anisotropy,
        ]
        .iter()
        .all(|v| v.is_finite())
            || spec.mip_lod_bias.abs() > limits.max_sampler_lod_bias
            || spec.min_lod > spec.max_lod
            || (spec.anisotropy_enable != 0
                && (self.core_features.sampler_anisotropy == 0
                    || !(1.0..=limits.max_sampler_anisotropy).contains(&spec.max_anisotropy)))
        {
            return Err(Error::Unsupported);
        }
        if spec.unnormalized_coordinates != 0
            && (spec.min_filter != spec.mag_filter
                || spec.mipmap_mode != vk::SamplerMipmapMode::NEAREST
                || spec.min_lod != 0.0
                || spec.max_lod != 0.0
                || spec.anisotropy_enable != 0
                || spec.compare_enable != 0
                || !matches!(
                    spec.address_mode_u,
                    vk::SamplerAddressMode::CLAMP_TO_EDGE | vk::SamplerAddressMode::CLAMP_TO_BORDER
                )
                || !matches!(
                    spec.address_mode_v,
                    vk::SamplerAddressMode::CLAMP_TO_EDGE | vk::SamplerAddressMode::CLAMP_TO_BORDER
                ))
        {
            return Err(Error::Unsupported);
        }
        let mut made = spec
            .anisotropy_enable(spec.anisotropy_enable != 0)
            .compare_enable(spec.compare_enable != 0)
            .unnormalized_coordinates(spec.unnormalized_coordinates != 0);
        if made.compare_enable == 0 {
            made.compare_op = vk::CompareOp::NEVER;
        }
        if made.anisotropy_enable == 0 {
            made.max_anisotropy = 1.0;
        }
        let floor = self.sampler_anisotropy_floor;
        if options.reduction == vk::SamplerReductionMode::WEIGHTED_AVERAGE
            && floor > made.max_anisotropy
            && spec.unnormalized_coordinates == 0
            && spec.compare_enable == 0
            && spec.min_filter == vk::Filter::LINEAR
            && spec.mag_filter == vk::Filter::LINEAR
            && spec.max_lod > spec.min_lod.max(0.0)
            && !matches!(
                spec.border_color,
                vk::BorderColor::INT_TRANSPARENT_BLACK
                    | vk::BorderColor::INT_OPAQUE_BLACK
                    | vk::BorderColor::INT_OPAQUE_WHITE
                    | vk::BorderColor::INT_CUSTOM_EXT
            )
        {
            made.anisotropy_enable = vk::TRUE;
            made.max_anisotropy = floor;
        }
        Ok(made)
    }
}
