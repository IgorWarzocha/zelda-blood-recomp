//! Record bounded decoder chunks with explicit source, scratch and image dependencies.
use super::{Decode, Payload};
use crate::Surface;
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
        self.payload.record(&self.image, command)
    }
}

impl Payload {
    pub(crate) fn record(&self, surface: &Surface, command: vk::CommandBuffer) {
        if !self.layers.is_empty() {
            self.record_layers(surface, command);
            return;
        }
        let image = &surface.0;
        let d = &image.ctx.vk;
        let w = &self.workspace;
        let pixels = w.pixels.handle;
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
            let writes = [image_write(image.handle, image_range)];
            unsafe {
                d.cmd_pipeline_barrier2(
                    command,
                    &vk::DependencyInfo::default()
                        .buffer_memory_barriers(&reads)
                        .image_memory_barriers(&writes),
                );
            }
            for c in &upload.chunks {
                let before = [scratch_write(pixels, c.decoded)];
                unsafe {
                    d.cmd_pipeline_barrier2(
                        command,
                        &vk::DependencyInfo::default().buffer_memory_barriers(&before),
                    );
                    w.dispatch(
                        command,
                        c.extent,
                        upload.source.buffer.address + upload.source.offset + c.source,
                        upload.pitch,
                        self.format,
                        [1, 0],
                    );
                    self.copy_strip(
                        surface,
                        command,
                        c.extent,
                        1,
                        c.decoded,
                        c.bc7_bytes,
                        &c.copy,
                    );
                }
            }
        }
    }

    pub(crate) fn release_seed_blocks(&self, surface: &Surface, command: vk::CommandBuffer) {
        if self.uploads.iter().any(|upload| upload.capture.is_some())
            && let Some(plane) = surface.0.encoded.get()
        {
            let barrier = buffer_range(plane.handle(), 0, vk::WHOLE_SIZE)
                .src_stage_mask(P::COPY)
                .src_access_mask(A::TRANSFER_WRITE)
                .dst_stage_mask(P::ALL_COMMANDS)
                .dst_access_mask(A::MEMORY_READ | A::MEMORY_WRITE);
            unsafe {
                surface.0.ctx.vk.cmd_pipeline_barrier2(
                    command,
                    &vk::DependencyInfo::default().buffer_memory_barriers(&[barrier]),
                );
            }
        }
    }

    fn record_layers(&self, surface: &Surface, command: vk::CommandBuffer) {
        let image = &surface.0;
        let d = &image.ctx.vk;
        let w = &self.workspace;
        let mut chunks = 0u64;
        let mut pixels = 0u64;
        for batch in &self.layers {
            let upload = &self.uploads[batch.upload];
            let buffer = &upload.source.buffer;
            let region = batch.copy.image_subresource;
            let reads = [
                buffer_range(buffer.handle, batch.source, batch.source_len)
                    .src_stage_mask(P::ALL_COMMANDS)
                    .src_access_mask(A::MEMORY_WRITE)
                    .dst_stage_mask(P::COMPUTE_SHADER)
                    .dst_access_mask(A::SHADER_STORAGE_READ),
                scratch_write(w.pixels.handle, batch.pixels),
            ];
            let writes = [image_write(
                image.handle,
                vk::ImageSubresourceRange::default()
                    .aspect_mask(region.aspect_mask)
                    .base_mip_level(region.mip_level)
                    .level_count(1)
                    .base_array_layer(region.base_array_layer)
                    .layer_count(region.layer_count),
            )];
            unsafe {
                d.cmd_pipeline_barrier2(
                    command,
                    &vk::DependencyInfo::default()
                        .buffer_memory_barriers(&reads)
                        .image_memory_barriers(&writes),
                );
                w.dispatch(
                    command,
                    batch.extent,
                    buffer.address + batch.source,
                    upload.pitch,
                    self.format,
                    [region.layer_count, batch.stride],
                );
                self.copy_strip(
                    surface,
                    command,
                    batch.extent,
                    region.layer_count,
                    batch.pixels,
                    batch.bc7_bytes,
                    &batch.copy,
                );
            }
            chunks += u64::from(region.layer_count);
            pixels += batch.pixels;
        }
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        static RECORDS: AtomicU64 = AtomicU64::new(0);
        let records = RECORDS.fetch_add(1, Relaxed) + 1;
        if records.is_power_of_two() {
            eprintln!(
                "nvn: ASTC layered record={records} uploads={} chunks={chunks} groups={} rgba_bytes={pixels}",
                self.uploads.len(),
                self.layers.len(),
            );
        }
    }

    unsafe fn copy_strip(
        &self,
        surface: &Surface,
        command: vk::CommandBuffer,
        extent: [u32; 2],
        layers: u32,
        pixel_bytes: u64,
        bc7_bytes: u64,
        copy: &vk::BufferImageCopy,
    ) {
        let image = &surface.0;
        let d = &image.ctx.vk;
        let pixels = self.workspace.pixels.handle;
        if self.format.is_bc7() {
            debug_assert!(copy.image_offset.x % 4 == 0 && copy.image_offset.y % 4 == 0);
            let bc7 = self
                .workspace
                .bc7_blocks
                .as_ref()
                .expect("BC7 scratch buffer required for BC7 ASTC target")
                .handle;
            let before_bc7 = [
                buffer_range(pixels, 0, pixel_bytes)
                    .src_stage_mask(P::COMPUTE_SHADER)
                    .src_access_mask(A::SHADER_STORAGE_WRITE)
                    .dst_stage_mask(P::COMPUTE_SHADER)
                    .dst_access_mask(A::SHADER_STORAGE_READ),
                buffer_range(bc7, 0, bc7_bytes)
                    .src_stage_mask(P::COPY | P::COMPUTE_SHADER)
                    .src_access_mask(A::TRANSFER_READ | A::SHADER_STORAGE_WRITE)
                    .dst_stage_mask(P::COMPUTE_SHADER)
                    .dst_access_mask(A::SHADER_STORAGE_WRITE),
            ];
            let after_bc7 = [buffer_range(bc7, 0, bc7_bytes)
                .src_stage_mask(P::COMPUTE_SHADER)
                .src_access_mask(A::SHADER_STORAGE_WRITE)
                .dst_stage_mask(P::COPY)
                .dst_access_mask(A::TRANSFER_READ)];
            unsafe {
                d.cmd_pipeline_barrier2(
                    command,
                    &vk::DependencyInfo::default().buffer_memory_barriers(&before_bc7),
                );
                self.workspace.dispatch_bc7(command, extent, layers);
                d.cmd_pipeline_barrier2(
                    command,
                    &vk::DependencyInfo::default().buffer_memory_barriers(&after_bc7),
                );
                d.cmd_copy_buffer_to_image(
                    command,
                    bc7,
                    image.handle,
                    vk::ImageLayout::GENERAL,
                    std::slice::from_ref(copy),
                );
            }
            return;
        }
        let after = [buffer_range(pixels, 0, pixel_bytes)
            .src_stage_mask(P::COMPUTE_SHADER)
            .src_access_mask(A::SHADER_STORAGE_WRITE)
            .dst_stage_mask(P::COPY)
            .dst_access_mask(A::TRANSFER_READ)];
        unsafe {
            d.cmd_pipeline_barrier2(
                command,
                &vk::DependencyInfo::default().buffer_memory_barriers(&after),
            );
            d.cmd_copy_buffer_to_image(
                command,
                pixels,
                image.handle,
                vk::ImageLayout::GENERAL,
                std::slice::from_ref(copy),
            );
        }
    }
}

fn scratch_write(buffer: vk::Buffer, size: u64) -> vk::BufferMemoryBarrier2<'static> {
    buffer_range(buffer, 0, size)
        .src_stage_mask(P::COPY | P::COMPUTE_SHADER)
        .src_access_mask(A::TRANSFER_READ | A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE)
        .dst_stage_mask(P::COMPUTE_SHADER)
        .dst_access_mask(A::SHADER_STORAGE_WRITE)
}

fn image_write(
    image: vk::Image,
    range: vk::ImageSubresourceRange,
) -> vk::ImageMemoryBarrier2<'static> {
    vk::ImageMemoryBarrier2::default()
        .image(image)
        .subresource_range(range)
        .old_layout(vk::ImageLayout::GENERAL)
        .new_layout(vk::ImageLayout::GENERAL)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .src_stage_mask(P::ALL_COMMANDS)
        .src_access_mask(A::MEMORY_READ | A::MEMORY_WRITE)
        .dst_stage_mask(P::COPY)
        .dst_access_mask(A::TRANSFER_WRITE)
}
