//! Record bounded decoder chunks with explicit source, scratch and image dependencies.
use super::Decode;
use ash::vk;
use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};

fn buffer_range(buffer: vk::Buffer, offset: u64, size: u64) -> vk::BufferMemoryBarrier2<'static> {
    vk::BufferMemoryBarrier2::default()
        .buffer(buffer)
        .offset(offset)
        .size(size)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
}

impl Decode {
    pub fn record(&self, command: vk::CommandBuffer) {
        let image = &self.image.0;
        let d = &image.ctx.vk;
        let w = &self.workspace;
        let pixels = w.pixels.handle;
        let scratch = P::COPY | P::COMPUTE_SHADER;
        for upload in &self.uploads {
            if let Some(copy) = &upload.capture {
                copy.record(command);
            }
            let source = upload.source.buffer.handle;
            let reads = [
                buffer_range(source, upload.source.offset, upload.source.len)
                    .src_stage_mask(P::ALL_COMMANDS)
                    .src_access_mask(A::MEMORY_WRITE)
                    .dst_stage_mask(P::COMPUTE_SHADER)
                    .dst_access_mask(A::SHADER_STORAGE_READ),
            ];
            let image_range = vk::ImageSubresourceRange::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .base_mip_level(upload.region.level)
                .level_count(1)
                .base_array_layer(upload.region.layer)
                .layer_count(1);
            let writes = [vk::ImageMemoryBarrier2::default()
                .image(image.handle)
                .subresource_range(image_range)
                .old_layout(vk::ImageLayout::GENERAL)
                .new_layout(vk::ImageLayout::GENERAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .src_stage_mask(P::ALL_COMMANDS)
                .src_access_mask(A::MEMORY_READ | A::MEMORY_WRITE)
                .dst_stage_mask(P::COPY)
                .dst_access_mask(A::TRANSFER_WRITE)];
            unsafe {
                d.cmd_pipeline_barrier2(
                    command,
                    &vk::DependencyInfo::default()
                        .buffer_memory_barriers(&reads)
                        .image_memory_barriers(&writes),
                );
            }
            for c in &upload.chunks {
                let before = [buffer_range(pixels, 0, c.decoded)
                    .src_stage_mask(scratch)
                    .src_access_mask(A::TRANSFER_READ | A::SHADER_STORAGE_WRITE)
                    .dst_stage_mask(P::COMPUTE_SHADER)
                    .dst_access_mask(A::SHADER_STORAGE_WRITE)];
                let after = [buffer_range(pixels, 0, c.decoded)
                    .src_stage_mask(P::COMPUTE_SHADER)
                    .src_access_mask(A::SHADER_STORAGE_WRITE)
                    .dst_stage_mask(P::COPY)
                    .dst_access_mask(A::TRANSFER_READ)];
                unsafe {
                    d.cmd_pipeline_barrier2(
                        command,
                        &vk::DependencyInfo::default().buffer_memory_barriers(&before),
                    );
                    w.dispatch(
                        command,
                        c,
                        upload.source.buffer.address + upload.source.offset + c.source,
                        upload.pitch,
                        self.format,
                    );
                    d.cmd_pipeline_barrier2(
                        command,
                        &vk::DependencyInfo::default().buffer_memory_barriers(&after),
                    );
                    d.cmd_copy_buffer_to_image(
                        command,
                        pixels,
                        image.handle,
                        vk::ImageLayout::GENERAL,
                        &[c.copy],
                    );
                }
            }
        }
    }
}
