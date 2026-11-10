use super::*;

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
        let limits = unsafe {
            self.loaded
                .instance()
                .get_physical_device_properties(self.adapter.physical)
        }
        .limits;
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
                && !(1.0..=limits.max_sampler_anisotropy).contains(&spec.max_anisotropy))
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
        let sampler = unsafe { self.logical.device.create_sampler(spec, None) }
            .map_err(|_| Error::Unsupported)?;
        self.graphics.samplers.insert(id, sampler);
        Ok(())
    }
}
