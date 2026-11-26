use crate::Error;
use ash::vk;

#[derive(Default)]
pub(in super::super) struct Attachment {
    pub image: vk::Image,
    pub view: vk::ImageView,
    memory: Option<crate::gpu::memory::GpuAllocation>,
    pub pool: vk::DescriptorPool,
    pub texel: vk::Extent2D,
    pub bytes: u64,
}
impl Attachment {
    pub(super) fn create(
        device: &ash::Device,
        allocator: &crate::gpu::memory::DeviceAllocator,
        extent: vk::Extent2D,
        texel: vk::Extent2D,
    ) -> Result<Self, Error> {
        let mut out = Self {
            texel,
            ..Self::default()
        };
        let result = (|| {
            out.image = unsafe {
                device.create_image(
                    &vk::ImageCreateInfo::default()
                        .image_type(vk::ImageType::TYPE_2D)
                        .format(vk::Format::R8_UINT)
                        .extent(vk::Extent3D {
                            width: extent.width,
                            height: extent.height,
                            depth: 1,
                        })
                        .mip_levels(1)
                        .array_layers(1)
                        .samples(vk::SampleCountFlags::TYPE_1)
                        .tiling(vk::ImageTiling::OPTIMAL)
                        .usage(
                            vk::ImageUsageFlags::STORAGE
                                | vk::ImageUsageFlags::FRAGMENT_SHADING_RATE_ATTACHMENT_KHR,
                        )
                        .sharing_mode(vk::SharingMode::EXCLUSIVE),
                    None,
                )
            }
            .map_err(|_| Error::Memory)?;
            let requirements = unsafe { device.get_image_memory_requirements(out.image) };
            out.bytes = requirements.size;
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
            out.view = unsafe {
                device.create_image_view(
                    &vk::ImageViewCreateInfo::default()
                        .image(out.image)
                        .view_type(vk::ImageViewType::TYPE_2D)
                        .format(vk::Format::R8_UINT)
                        .subresource_range(
                            vk::ImageSubresourceRange::default()
                                .aspect_mask(vk::ImageAspectFlags::COLOR)
                                .level_count(1)
                                .layer_count(1),
                        ),
                    None,
                )
            }
            .map_err(|_| Error::Memory)?;
            out.pool = unsafe {
                device.create_descriptor_pool(
                    &vk::DescriptorPoolCreateInfo::default()
                        .max_sets(1)
                        .pool_sizes(&[
                            vk::DescriptorPoolSize::default()
                                .ty(vk::DescriptorType::SAMPLED_IMAGE)
                                .descriptor_count(1),
                            vk::DescriptorPoolSize::default()
                                .ty(vk::DescriptorType::STORAGE_IMAGE)
                                .descriptor_count(1),
                        ]),
                    None,
                )
            }
            .map_err(|_| Error::Memory)?;
            Ok(())
        })();
        match result {
            Ok(()) => Ok(out),
            Err(error) => {
                out.destroy(device);
                Err(error)
            }
        }
    }
    pub(in super::super) fn destroy(self, device: &ash::Device) {
        unsafe {
            device.destroy_descriptor_pool(self.pool, None);
            device.destroy_image_view(self.view, None);
            device.destroy_image(self.image, None);
            drop(self.memory);
        }
    }
}
