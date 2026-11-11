use super::*;

impl GameRenderer {
    pub(in super::super) fn allocate_descriptors(
        &self,
        set_layout: vk::DescriptorSetLayout,
        resolved: ResolvedDescriptors,
    ) -> Result<(vk::DescriptorPool, vk::DescriptorSet), Error> {
        let ResolvedDescriptors {
            buffers,
            images,
            texels,
            buffer_keys,
            image_keys,
            sizes,
            ..
        } = resolved;
        let device = &self.logical.device;
        let pool = unsafe {
            device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(1)
                    .pool_sizes(&sizes),
                None,
            )
        }
        .map_err(|_| Error::Memory)?;
        let sets = match unsafe {
            device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(pool)
                    .set_layouts(&[set_layout]),
            )
        } {
            Ok(sets) => sets,
            Err(_) => {
                unsafe { device.destroy_descriptor_pool(pool, None) };
                return Err(Error::Memory);
            }
        };
        let set = sets[0];
        let mut writes = Vec::new();
        let mut start = 0;
        while start < buffer_keys.len() {
            let (binding, element, kind) = buffer_keys[start];
            let mut end = start + 1;
            while end < buffer_keys.len()
                && buffer_keys[end] == (binding, element + (end - start) as u32, kind)
            {
                end += 1;
            }
            writes.push(
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(binding)
                    .dst_array_element(element)
                    .descriptor_type(kind)
                    .buffer_info(&buffers[start..end]),
            );
            start = end;
        }
        let mut start = 0;
        while start < image_keys.len() {
            let (binding, element, kind) = image_keys[start];
            let mut end = start + 1;
            while end < image_keys.len()
                && image_keys[end] == (binding, element + (end - start) as u32, kind)
            {
                end += 1;
            }
            let write = vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(binding)
                .dst_array_element(element)
                .descriptor_type(kind);
            writes.push(if super::super::texel::is_texel(kind) {
                write.texel_buffer_view(&texels[start..end])
            } else {
                write.image_info(&images[start..end])
            });
            start = end;
        }
        unsafe { device.update_descriptor_sets(&writes, &[]) };
        Ok((pool, set))
    }
}
