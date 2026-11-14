use super::*;

impl GameRenderer {
    pub(in super::super) fn allocate_descriptors(
        &mut self,
        set_layout: vk::DescriptorSetLayout,
        resolved: ResolvedDescriptors,
    ) -> Result<super::super::super::descriptor_arena::Lease, Error> {
        let ResolvedDescriptors {
            buffers,
            images,
            texels,
            buffer_keys,
            image_keys,
            sizes,
            ..
        } = resolved;
        let lease = self.allocate_descriptor_set(set_layout, &sizes)?;
        let set = lease.set;
        let device = &self.logical.device;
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
        Ok(lease)
    }
}
