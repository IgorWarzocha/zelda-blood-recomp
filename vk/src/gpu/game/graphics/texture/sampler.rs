use super::*;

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
        if !spec.p_next.is_null() || !spec.flags.is_empty() {
            return Err(Error::Unsupported);
        }
        if !self.logical.sampler_mirror_clamp_to_edge
            && [
                spec.address_mode_u,
                spec.address_mode_v,
                spec.address_mode_w,
            ]
            .contains(&vk::SamplerAddressMode::MIRROR_CLAMP_TO_EDGE)
        {
            return Err(Error::Unsupported);
        }
        let limits = &self.adapter.limits;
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
                && (!self.logical.sampler_anisotropy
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
        let mut made = *spec;
        let floor = self.logical.sampler_anisotropy_floor;
        if floor > 0.0
            && spec.unnormalized_coordinates == 0
            && spec.min_filter == vk::Filter::LINEAR
            && spec.max_lod > 0.0
        {
            let times = spec
                .max_anisotropy
                .max(floor)
                .min(limits.max_sampler_anisotropy);
            if times > 1.0 && (spec.anisotropy_enable == 0 || times > spec.max_anisotropy) {
                made.anisotropy_enable = vk::TRUE;
                made.max_anisotropy = times;
            }
        }
        // One adjusted, limit-checked specification owns both native ABIs.
        // Encoding the original guest spec here would silently undo the floor
        // on the normal descriptor-heap path despite the sampler handle.
        let spec = &made;
        let sampler = unsafe { self.logical.device.create_sampler(spec, None) }
            .map_err(|_| Error::Unsupported)?;
        // Encode the same validated facts used by vkCreateSampler, once, not
        // a newly invented default or a repeated per-draw descriptor query.
        let heap = if let Some(native) = &self.logical.native_graphics {
            let mut bytes =
                crate::gpu::descriptor_heap::Bytes::new(native.heap.properties.sampler_size)?;
            if let Err(error) =
                native
                    .heap
                    .sampler(&self.logical.device, spec, bytes.as_mut_slice())
            {
                unsafe {
                    self.logical.device.destroy_sampler(sampler, None);
                }
                return Err(error);
            }
            Some(bytes)
        } else {
            None
        };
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
