//! Convert NV palette indices to a native KHR shading-rate attachment on GPU.
//! The scratch allocation lives through the draw's physical completion.
mod attachment;
mod pipeline;
use super::{super::GameRenderer, DrawPacket};
use crate::Error;
use ash::vk;
pub(super) use attachment::Attachment;

#[derive(Default)]
pub(super) struct Converter {
    pipeline: vk::Pipeline,
    layout: vk::PipelineLayout,
    descriptors: vk::DescriptorSetLayout,
}
impl Converter {
    pub(super) fn destroy(&mut self, device: &ash::Device) {
        unsafe {
            device.destroy_pipeline(self.pipeline, None);
            device.destroy_pipeline_layout(self.layout, None);
            device.destroy_descriptor_set_layout(self.descriptors, None);
        }
        *self = Self::default();
    }
}
impl GameRenderer {
    pub(super) fn prepare_shading_rate(
        &mut self,
        packet: &DrawPacket<'_>,
    ) -> Result<Option<Attachment>, Error> {
        let Some(rate) = packet.shading_rate else {
            return Ok(None);
        };
        let Some(caps) = self.logical.shading_rate.as_ref() else {
            return Err(Error::Unsupported);
        };
        let pipeline = self
            .graphics
            .pipelines
            .get(&packet.pipeline)
            .ok_or(Error::Missing)?;
        let mut coarse = false;
        for encoded in rate.rates.into_iter().flat_map(|attachment| {
            pipeline
                .shading_rate
                .primitive_rates
                .into_iter()
                .map(move |primitive| {
                    let combine = |a: u32, b: u32| match pipeline.shading_rate.combiner {
                        vk::FragmentShadingRateCombinerOpKHR::MIN => a.min(b),
                        vk::FragmentShadingRateCombinerOpKHR::MAX => a.max(b),
                        vk::FragmentShadingRateCombinerOpKHR::KEEP => a,
                        _ => b,
                    };
                    (combine(primitive >> 2, attachment >> 2) << 2)
                        | combine(primitive & 3, attachment & 3)
                })
        }) {
            coarse |= encoded != 0;
            let extent = vk::Extent2D {
                width: 1 << ((encoded >> 2) & 3),
                height: 1 << (encoded & 3),
            };
            if !caps.rates.contains(&extent) {
                eprintln!(
                    "vk.shading_rate_failure: requested fragment {extent:?} unsupported; available={:?}",
                    caps.rates
                );
                return Err(Error::Unsupported);
            }
        }
        if !caps.shader_sample_mask && coarse && pipeline.writes_sample_mask {
            eprintln!("vk.shading_rate_failure: native rate with shader SampleMask unavailable");
            return Err(Error::Unsupported);
        }
        let texel = caps.texel;
        let source = self.graphics.views.get(&rate.view).ok_or(Error::Missing)?;
        let image = self
            .graphics
            .images
            .get(&source.image)
            .ok_or(Error::Missing)?;
        if source.format != vk::Format::R8_UINT
            || source.layers != 1
            || source.depth_slice
            || !source.usage.contains(vk::ImageUsageFlags::SAMPLED)
            || !image.initialized(source)
        {
            eprintln!(
                "vk.shading_rate_failure: source must be an initialized single-layer R8_UINT sampled view"
            );
            return Err(Error::Unsupported);
        }
        let source_handle = source.handle;
        let width = (packet.area.offset.x as u32)
            .checked_add(packet.area.extent.width)
            .ok_or(Error::Memory)?;
        let height = (packet.area.offset.y as u32)
            .checked_add(packet.area.extent.height)
            .ok_or(Error::Memory)?;
        if rate.flip_y && height % 16 != 0 {
            eprintln!(
                "vk.shading_rate_failure: lower-left height {height} crosses NV cells on the native grid"
            );
            return Err(Error::Unsupported);
        }
        let extent = vk::Extent2D {
            width: width.div_ceil(texel.width),
            height: height.div_ceil(texel.height),
        };
        let device = self.logical.device.clone();
        self.graphics
            .shading_rate
            .prepare(&device, &self.logical.pipeline_cache)?;
        let converter = &self.graphics.shading_rate;
        let (pipeline, layout, descriptors) =
            (converter.pipeline, converter.layout, converter.descriptors);
        let attachment = Attachment::create(&device, &self.adapter.memory, extent, texel)?;
        let result = (|| {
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
            let command = self.begin_graphics()?;
            super::command::memory_barrier(&device, command);
            super::command::image_barrier(
                &device,
                command,
                attachment.image,
                vk::ImageAspectFlags::COLOR,
                1,
                1,
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::GENERAL,
            );
            let params: Vec<u8> = rate
                .rates
                .into_iter()
                .chain([
                    extent.width,
                    extent.height,
                    texel.width,
                    texel.height,
                    u32::from(rate.flip_y),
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
                device.cmd_push_constants(
                    command,
                    layout,
                    vk::ShaderStageFlags::COMPUTE,
                    0,
                    &params,
                );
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
                .dst_stage_mask(vk::PipelineStageFlags2::FRAGMENT_SHADING_RATE_ATTACHMENT_KHR)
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
            self.finish_graphics()
        })();
        if let Err(error) = result {
            self.defer_release(move |device| attachment.destroy(device));
            return Err(error);
        }
        Ok(Some(attachment))
    }
}
