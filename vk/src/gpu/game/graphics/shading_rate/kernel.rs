//! The retained and immediate recorders bind the same palette converter.
use super::{Allocation, Converter};
use crate::Error;
use ash::vk;

#[derive(Clone, Copy)]
pub(super) struct Kernel {
    pub pipeline: vk::Pipeline,
    pub layout: vk::PipelineLayout,
    pub descriptors: vk::DescriptorSetLayout,
}
impl Converter {
    pub(super) fn kernel(&self) -> Kernel {
        Kernel {
            pipeline: self.pipeline,
            layout: self.layout,
            descriptors: self.descriptors,
        }
    }
}
impl Kernel {
    pub(super) fn bind(
        self,
        device: &ash::Device,
        attachment: &Allocation,
        source_handle: vk::ImageView,
    ) -> Result<vk::DescriptorSet, Error> {
        let descriptors = self.descriptors;
        let set = unsafe {
            device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(attachment.pool)
                    .set_layouts(&[descriptors]),
            )
        }
        .map_err(|_| Error::Memory)?[0];
        let infos = [
            vk::DescriptorImageInfo::default()
                .image_view(source_handle)
                .image_layout(vk::ImageLayout::GENERAL),
            vk::DescriptorImageInfo::default()
                .image_view(attachment.view)
                .image_layout(vk::ImageLayout::GENERAL),
        ];
        let writes = [
            vk::DescriptorType::SAMPLED_IMAGE,
            vk::DescriptorType::STORAGE_IMAGE,
        ]
        .into_iter()
        .enumerate()
        .map(|(i, kind)| {
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(i as u32)
                .descriptor_type(kind)
                .image_info(std::slice::from_ref(&infos[i]))
        })
        .collect::<Vec<_>>();
        unsafe { device.update_descriptor_sets(&writes, &[]) };

        Ok(set)
    }

    pub(super) fn record(
        self,
        device: &ash::Device,
        command: vk::CommandBuffer,
        attachment: &Allocation,
        set: vk::DescriptorSet,
        rates: [u32; 16],
        extent: vk::Extent2D,
        flip_y: bool,
        height: u32,
    ) {
        let Self {
            pipeline, layout, ..
        } = self;
        let texel = attachment.texel;
        // Contents are discarded every execution. A replay may still follow a
        // previous use of this private destination as a KHR rate attachment.
        let begin = vk::ImageMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::FRAGMENT_SHADING_RATE_ATTACHMENT_KHR)
            .dst_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
            .dst_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE)
            .old_layout(vk::ImageLayout::UNDEFINED)
            .new_layout(vk::ImageLayout::GENERAL)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(attachment.image)
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .level_count(1)
                    .layer_count(1),
            );
        unsafe {
            device.cmd_pipeline_barrier2(
                command,
                &vk::DependencyInfo::default().image_memory_barriers(&[begin]),
            )
        };
        let params: Vec<u8> = rates
            .into_iter()
            .chain([
                extent.width,
                extent.height,
                texel.width,
                texel.height,
                u32::from(flip_y),
                height,
            ])
            .flat_map(u32::to_ne_bytes)
            .collect();
        unsafe {
            device.cmd_bind_pipeline(command, vk::PipelineBindPoint::COMPUTE, pipeline);
            device.cmd_bind_descriptor_sets(
                command,
                vk::PipelineBindPoint::COMPUTE,
                layout,
                0,
                &[set],
                &[],
            );
            device.cmd_push_constants(command, layout, vk::ShaderStageFlags::COMPUTE, 0, &params);
            device.cmd_dispatch(
                command,
                extent.width.div_ceil(8),
                extent.height.div_ceil(8),
                1,
            );
        }
        // KHR attachment reads have their own pipeline stage/access; an
        // ALL_COMMANDS read/write barrier alone does not declare the layout.
        let barrier = vk::ImageMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
            .src_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE)
            .dst_stage_mask(
                vk::PipelineStageFlags2::FRAGMENT_SHADING_RATE_ATTACHMENT_KHR
                    | vk::PipelineStageFlags2::ALL_GRAPHICS,
            )
            .dst_access_mask(vk::AccessFlags2::FRAGMENT_SHADING_RATE_ATTACHMENT_READ_KHR)
            .old_layout(vk::ImageLayout::GENERAL)
            .new_layout(vk::ImageLayout::FRAGMENT_SHADING_RATE_ATTACHMENT_OPTIMAL_KHR)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(attachment.image)
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .level_count(1)
                    .layer_count(1),
            );
        unsafe {
            device.cmd_pipeline_barrier2(
                command,
                &vk::DependencyInfo::default().image_memory_barriers(&[barrier]),
            )
        };
    }
}
