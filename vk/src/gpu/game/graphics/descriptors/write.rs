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
            sizes,
            ..
        } = resolved;
        let lease = self.allocate_descriptor_set(set_layout, &sizes)?;
        let set = lease.set;
        // Only the descriptor-set route needs contiguous arrays for grouped
        // driver writes. Heap snapshots use the original validated entries.
        let buffer_infos: Vec<_> = buffers.iter().map(|entry| entry.info).collect();
        let image_infos: Vec<_> = images.iter().map(|entry| entry.info).collect();
        let texels: Vec<_> = images.iter().map(|entry| entry.texel).collect();
        let device = &self.logical.device;
        let mut writes = Vec::new();
        let mut start = 0;
        while start < buffers.len() {
            let (binding, element, kind) = buffers[start].slot;
            let mut end = start + 1;
            while end < buffers.len()
                && buffers[end].slot == (binding, element + (end - start) as u32, kind)
            {
                end += 1;
            }
            writes.push(
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(binding)
                    .dst_array_element(element)
                    .descriptor_type(kind)
                    .buffer_info(&buffer_infos[start..end]),
            );
            start = end;
        }
        let mut start = 0;
        while start < images.len() {
            let (binding, element, kind) = images[start].slot;
            let mut end = start + 1;
            while end < images.len()
                && images[end].slot == (binding, element + (end - start) as u32, kind)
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
                write.image_info(&image_infos[start..end])
            });
            start = end;
        }
        unsafe { device.update_descriptor_sets(&writes, &[]) };
        Ok(lease)
    }
}
