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
            buffer_keys,
            image_keys,
            sizes,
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
        for (&(binding, element, kind), info) in buffer_keys.iter().zip(&buffers) {
            writes.push(
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(binding)
                    .dst_array_element(element)
                    .descriptor_type(kind)
                    .buffer_info(std::slice::from_ref(info)),
            );
        }
        for (&(binding, element, kind), info) in image_keys.iter().zip(&images) {
            writes.push(
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(binding)
                    .dst_array_element(element)
                    .descriptor_type(kind)
                    .image_info(std::slice::from_ref(info)),
            );
        }
        unsafe { device.update_descriptor_sets(&writes, &[]) };
        Ok((pool, set))
    }
}
