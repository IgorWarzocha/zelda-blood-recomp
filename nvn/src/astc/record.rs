//! Record bounded decoder chunks with explicit source, scratch and image dependencies.
use super::{Decode, workspace::Source};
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
        let blocks = w.blocks.handle;
        let scratch = P::COPY | P::COMPUTE_SHADER;
        for upload in &self.uploads {
            let (binding, input_stage, input_access) = match &upload.binding {
                Source::Staged => (&w.scratch_set, P::COPY, A::TRANSFER_READ),
                Source::Direct(b) => (&b.binding, P::COMPUTE_SHADER, A::SHADER_STORAGE_READ),
            };
            let source = upload.source.buffer.handle;
            let reads = [
                buffer_range(source, upload.source.offset, upload.source.len)
                    .src_stage_mask(P::ALL_COMMANDS)
                    .src_access_mask(A::MEMORY_WRITE)
                    .dst_stage_mask(input_stage)
                    .dst_access_mask(input_access),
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
                w.pipeline.bind(command, binding);
                d.cmd_pipeline_barrier2(
                    command,
                    &vk::DependencyInfo::default()
                        .buffer_memory_barriers(&reads)
                        .image_memory_barriers(&writes),
                );
            }
            for c in &upload.chunks {
                let input_block = match &upload.binding {
                    Source::Direct(b) => ((c.source - b.offset) / 16) as u32,
                    Source::Staged => {
                        let prepare = [buffer_range(blocks, 0, c.compressed)
                            .src_stage_mask(scratch)
                            .src_access_mask(A::SHADER_STORAGE_READ | A::TRANSFER_WRITE)
                            .dst_stage_mask(P::COPY)
                            .dst_access_mask(A::TRANSFER_WRITE)];
                        let tight = [vk::BufferCopy {
                            src_offset: c.source,
                            dst_offset: 0,
                            size: c.compressed,
                        }];
                        unsafe {
                            d.cmd_pipeline_barrier2(
                                command,
                                &vk::DependencyInfo::default().buffer_memory_barriers(&prepare),
                            );
                            d.cmd_copy_buffer(
                                command,
                                source,
                                blocks,
                                if c.pitched.is_empty() {
                                    &tight
                                } else {
                                    &c.pitched
                                },
                            );
                        }
                        0
                    }
                };
                let before = [
                    buffer_range(pixels, 0, c.decoded)
                        .src_stage_mask(scratch)
                        .src_access_mask(A::TRANSFER_READ | A::SHADER_STORAGE_WRITE)
                        .dst_stage_mask(P::COMPUTE_SHADER)
                        .dst_access_mask(A::SHADER_STORAGE_WRITE),
                    buffer_range(blocks, 0, c.compressed)
                        .src_stage_mask(P::COPY)
                        .src_access_mask(A::TRANSFER_WRITE)
                        .dst_stage_mask(P::COMPUTE_SHADER)
                        .dst_access_mask(A::SHADER_STORAGE_READ),
                ];
                let after = [buffer_range(pixels, 0, c.decoded)
                    .src_stage_mask(P::COMPUTE_SHADER)
                    .src_access_mask(A::SHADER_STORAGE_WRITE)
                    .dst_stage_mask(P::COPY)
                    .dst_access_mask(A::TRANSFER_READ)];
                let staged = matches!(upload.binding, Source::Staged);
                unsafe {
                    d.cmd_pipeline_barrier2(
                        command,
                        &vk::DependencyInfo::default()
                            .buffer_memory_barriers(&before[..1 + usize::from(staged)]),
                    );
                    w.pipeline.dispatch(
                        command,
                        input_block,
                        c.extent,
                        self.format.block,
                        self.format.srgb,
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
