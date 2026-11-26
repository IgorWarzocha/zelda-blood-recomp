use crate::Error;
use ash::vk;

#[derive(Default)]
pub(super) struct Allocation {
    pub image: vk::Image,
    memory: Option<crate::gpu::memory::GpuAllocation>,
    pub aspect: vk::ImageAspectFlags,
    pub target: vk::ImageView,
    source: vk::ImageView,
    pub layers: Vec<vk::ImageView>,
    pool: vk::DescriptorPool,
    pub set: vk::DescriptorSet,
}
impl Allocation {
    pub(super) fn create(
        device: &ash::Device,
        allocator: &crate::gpu::memory::DeviceAllocator,
        format: vk::Format,
        width: u32,
        height: u32,
        samples: u32,
        target: vk::Image,
        target_format: vk::Format,
        layer: u32,
        aspect: vk::ImageAspectFlags,
        upload: bool,
        set_layout: vk::DescriptorSetLayout,
    ) -> Result<Self, Error> {
        let mut out = Self {
            aspect,
            ..Self::default()
        };
        let result = (|| {
            let usage = if upload {
                vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST
            } else {
                vk::ImageUsageFlags::TRANSFER_SRC
                    | if aspect == vk::ImageAspectFlags::COLOR {
                        vk::ImageUsageFlags::COLOR_ATTACHMENT
                    } else {
                        vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT
                    }
            };
            out.image = unsafe {
                device.create_image(
                    &vk::ImageCreateInfo::default()
                        .image_type(vk::ImageType::TYPE_2D)
                        .format(format)
                        .extent(vk::Extent3D {
                            width,
                            height,
                            depth: 1,
                        })
                        .mip_levels(1)
                        .array_layers(samples)
                        .samples(vk::SampleCountFlags::TYPE_1)
                        .tiling(vk::ImageTiling::OPTIMAL)
                        .usage(usage),
                    None,
                )
            }
            .map_err(|_| Error::Memory)?;
            let requirements = unsafe { device.get_image_memory_requirements(out.image) };
            let allocation = allocator
                .allocate_image(
                    out.image,
                    crate::gpu::memory::Request {
                        required: vk::MemoryPropertyFlags::DEVICE_LOCAL,
                        preferred: vk::MemoryPropertyFlags::empty(),
                        memory_type_bits: requirements.memory_type_bits,
                        dedicated: false,
                        map: false,
                    },
                )
                .map_err(crate::gpu::memory::AllocationFailure::Vulkan)?;
            unsafe { allocation.bind_image(out.image) }.map_err(|_| Error::Memory)?;
            out.memory = Some(allocation);
            let view = |image, format, kind, base_layer, count| {
                unsafe {
                    device.create_image_view(
                        &vk::ImageViewCreateInfo::default()
                            .image(image)
                            .format(format)
                            .view_type(kind)
                            .subresource_range(
                                vk::ImageSubresourceRange::default()
                                    .aspect_mask(aspect)
                                    .base_mip_level(0)
                                    .level_count(1)
                                    .base_array_layer(base_layer)
                                    .layer_count(count),
                            ),
                        None,
                    )
                }
                .map_err(|_| Error::Unsupported)
            };
            out.target = view(target, target_format, vk::ImageViewType::TYPE_2D, layer, 1)?;
            if upload {
                out.source = view(
                    out.image,
                    format,
                    vk::ImageViewType::TYPE_2D_ARRAY,
                    0,
                    samples,
                )?;
            } else {
                for sample in 0..samples {
                    out.layers.push(view(
                        out.image,
                        format,
                        vk::ImageViewType::TYPE_2D,
                        sample,
                        1,
                    )?);
                }
            }
            out.pool = unsafe {
                device.create_descriptor_pool(
                    &vk::DescriptorPoolCreateInfo::default()
                        .max_sets(1)
                        .pool_sizes(&[vk::DescriptorPoolSize::default()
                            .ty(vk::DescriptorType::SAMPLED_IMAGE)
                            .descriptor_count(1)]),
                    None,
                )
            }
            .map_err(|_| Error::Memory)?;
            out.set = unsafe {
                device.allocate_descriptor_sets(
                    &vk::DescriptorSetAllocateInfo::default()
                        .descriptor_pool(out.pool)
                        .set_layouts(&[set_layout]),
                )
            }
            .map_err(|_| Error::Memory)?[0];
            unsafe {
                device.update_descriptor_sets(
                    &[vk::WriteDescriptorSet::default()
                        .dst_set(out.set)
                        .dst_binding(0)
                        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                        .image_info(&[vk::DescriptorImageInfo::default()
                            .image_view(if upload { out.source } else { out.target })
                            .image_layout(vk::ImageLayout::GENERAL)])],
                    &[],
                );
            }
            Ok(())
        })();
        if let Err(error) = result {
            out.destroy(device);
            return Err(error);
        }
        Ok(out)
    }

    pub(super) fn destroy(self, device: &ash::Device) {
        unsafe {
            device.destroy_descriptor_pool(self.pool, None);
            device.destroy_image_view(self.source, None);
            device.destroy_image_view(self.target, None);
            for layer in self.layers {
                device.destroy_image_view(layer, None);
            }
            device.destroy_image(self.image, None);
            drop(self.memory);
        }
    }
}
