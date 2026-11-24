use super::*;
use crate::gpu::logical::Logical;

#[derive(Debug)]
pub(in crate::gpu::game::graphics) struct Sampler {
    pub identity: crate::gpu::resource_identity::Identity,
    pub handle: vk::Sampler,
    pub heap: Option<crate::gpu::descriptor_heap::Bytes>,
}

impl GameRenderer {
    pub fn create_sampler(
        &mut self,
        id: u64,
        spec: &vk::SamplerCreateInfo<'_>,
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if self.graphics.samplers.contains_key(&id) {
            return Err(Error::Phase);
        }
        let spec = &self.logical.sampler_spec(spec)?;
        // Encode the same validated facts used by vkCreateSampler, once, not
        // a newly invented default or a repeated per-draw descriptor query.
        let heap = if let Some(native) = &self.logical.native_graphics {
            let mut bytes =
                crate::gpu::descriptor_heap::Bytes::new(native.heap.properties.sampler_size)?;
            native
                .heap
                .sampler(&self.logical.device, spec, bytes.as_mut_slice())?;
            Some(bytes)
        } else {
            None
        };
        let sampler = unsafe { self.logical.device.create_sampler(spec, None) }
            .map_err(|_| Error::Unsupported)?;
        self.graphics.samplers.insert(
            id,
            Sampler {
                identity: crate::gpu::resource_identity::Identity::new(),
                handle: sampler,
                heap,
            },
        );
        Ok(())
    }
}

impl super::super::RetainedDevice {
    /// Qualify a guest sampler on the enabled device before keying or encoding it.
    pub fn sampler_spec<'a>(
        &self,
        spec: &vk::SamplerCreateInfo<'a>,
    ) -> Result<vk::SamplerCreateInfo<'a>, Error> {
        self.owner.logical.sampler_spec(spec)
    }
}

impl Logical {
    fn sampler_spec<'a>(
        &self,
        spec: &vk::SamplerCreateInfo<'a>,
    ) -> Result<vk::SamplerCreateInfo<'a>, Error> {
        self.sampler_spec_with_options(spec, super::super::SamplerOptions::default())
    }

    pub(in crate::gpu) fn sampler_spec_with_options<'a>(
        &self,
        spec: &vk::SamplerCreateInfo<'a>,
        options: super::super::SamplerOptions,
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
