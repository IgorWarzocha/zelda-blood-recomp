use super::tables::TABLES;
use crate::{
    Error,
    gpu::{
        buffer::Buffer,
        game::{GameRenderer, graphics::TextureUpload},
    },
};
use ash::vk;

// Both decoded output and compressed scratch are bounded independently of mip size.
const CHUNK_BYTES: u64 = 32 * 1024 * 1024;

struct Chunk {
    source: u64,
    input: u64,
    width: u32,
    height: u32,
    copy: vk::BufferImageCopy,
}

#[derive(Default)]
pub(super) struct Resources {
    buffers: Vec<Buffer>,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
    tables_ready: bool,
}

impl Resources {
    pub(super) fn destroy(self, device: &ash::Device) {
        unsafe { device.destroy_descriptor_pool(self.pool, None) };
        for buffer in self.buffers {
            buffer.destroy(device);
        }
    }
}

fn barrier(
    device: &ash::Device,
    command: vk::CommandBuffer,
    src_stage: vk::PipelineStageFlags2,
    src_access: vk::AccessFlags2,
    dst_stage: vk::PipelineStageFlags2,
    dst_access: vk::AccessFlags2,
) {
    let memory = vk::MemoryBarrier2::default()
        .src_stage_mask(src_stage)
        .src_access_mask(src_access)
        .dst_stage_mask(dst_stage)
        .dst_access_mask(dst_access);
    unsafe {
        device.cmd_pipeline_barrier2(
            command,
            &vk::DependencyInfo::default().memory_barriers(&[memory]),
        )
    };
}

impl GameRenderer {
    /// Decode tight ASTC blocks directly on the GPU; bytes remain compressed in
    /// the caller's guest shadow. No compressed re-encoding or CPU readback.
    pub fn upload_astc_texture(
        &mut self,
        id: u64,
        block_extent: [u32; 2],
        srgb: bool,
        uploads: &[TextureUpload<'_>],
    ) -> Result<(), Error> {
        self.upload_astc_source(id, block_extent, srgb, uploads, None)
    }

    /// Consume tight ASTC blocks already resident in a GPU buffer. Upload byte
    /// slices are empty; region geometry supplies each concatenated byte count.
    pub fn upload_astc_texture_buffer(
        &mut self,
        id: u64,
        block_extent: [u32; 2],
        srgb: bool,
        uploads: &[TextureUpload<'_>],
        buffer: u64,
        offset: u64,
    ) -> Result<(), Error> {
        self.upload_astc_source(id, block_extent, srgb, uploads, Some((buffer, offset)))
    }

    fn upload_astc_source(
        &mut self,
        id: u64,
        block_extent: [u32; 2],
        srgb: bool,
        uploads: &[TextureUpload<'_>],
        resident: Option<(u64, u64)>,
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let [bw, bh] = block_extent;
        if !matches!(
            (bw, bh),
            (4, 4)
                | (5, 4)
                | (5, 5)
                | (6, 5)
                | (6, 6)
                | (8, 5)
                | (8, 6)
                | (8, 8)
                | (10, 5)
                | (10, 6)
                | (10, 8)
                | (10, 10)
                | (12, 10)
                | (12, 12)
        ) {
            return Err(Error::Unsupported);
        }
        let image = self.graphics.images.get(&id).ok_or(Error::Missing)?;
        let expected_format = if srgb {
            vk::Format::R8G8B8A8_SRGB
        } else {
            vk::Format::R8G8B8A8_UNORM
        };
        if image.format != expected_format
            || image.aspect != vk::ImageAspectFlags::COLOR
            || !image.usage.contains(vk::ImageUsageFlags::TRANSFER_DST)
        {
            return Err(Error::Unsupported);
        }

        // Validate every upload before allocating or recording anything. A strip
        // contains whole block rows from exactly one depth slice. Its last row
        // can be short, so edge mips are decoded with their real pixel height.
        let mut chunks = Vec::new();
        let mut source_size = 0u64;
        let mut full = Vec::new();
        let mut cap_input = 0;
        let mut cap_output = 0;
        for upload in uploads {
            if upload.level >= image.levels || upload.layer >= image.layers {
                return Err(Error::Memory);
            }
            let mip = vk::Extent3D {
                width: (image.extent.width >> upload.level).max(1),
                height: (image.extent.height >> upload.level).max(1),
                depth: (image.extent.depth >> upload.level).max(1),
            };
            let o = upload.offset;
            let e = upload.extent;
            if o.x < 0
                || o.y < 0
                || o.z < 0
                || e.width == 0
                || e.height == 0
                || e.depth == 0
                || (o.x as u32)
                    .checked_add(e.width)
                    .is_none_or(|v| v > mip.width)
                || (o.y as u32)
                    .checked_add(e.height)
                    .is_none_or(|v| v > mip.height)
                || (o.z as u32)
                    .checked_add(e.depth)
                    .is_none_or(|v| v > mip.depth)
                || o.x as u32 % bw != 0
                || o.y as u32 % bh != 0
                || (e.width % bw != 0 && o.x as u32 + e.width != mip.width)
                || (e.height % bh != 0 && o.y as u32 + e.height != mip.height)
            {
                return Err(Error::Memory);
            }
            let bx = e.width.div_ceil(bw);
            let by = e.height.div_ceil(bh);
            let input_row = u64::from(bx) * 16;
            let output_row = u64::from(e.width) * 4;
            let slice = input_row.checked_mul(u64::from(by)).ok_or(Error::Memory)?;
            let bytes = slice.checked_mul(u64::from(e.depth)).ok_or(Error::Memory)?;
            let source_end = source_size.checked_add(bytes).ok_or(Error::Memory)?;
            if resident.is_none() && upload.bytes.len() as u64 != bytes {
                return Err(Error::Memory);
            }
            // Vulkan guarantees at least 65535 workgroups on each dispatch axis.
            let bpw = if bw * bh <= 64 { 64 / (bw * bh) } else { 1 };
            let rows = (CHUNK_BYTES / (output_row * u64::from(bh)))
                .min(CHUNK_BYTES / input_row)
                .min(65535);
            if rows == 0 || bx.div_ceil(bpw) > 65535 {
                return Err(Error::Unsupported);
            }
            let rows = rows as u32;
            for z in 0..e.depth {
                let mut y = 0;
                while y < by {
                    let block_rows = rows.min(by - y);
                    let height = (block_rows * bh).min(e.height - y * bh);
                    let input = input_row * u64::from(block_rows);
                    let output = output_row * u64::from(height);
                    cap_input = cap_input.max(input);
                    cap_output = cap_output.max(output);
                    chunks.push(Chunk {
                        source: source_size + slice * u64::from(z) + input_row * u64::from(y),
                        input,
                        width: e.width,
                        height,
                        copy: vk::BufferImageCopy::default()
                            .image_subresource(
                                vk::ImageSubresourceLayers::default()
                                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                                    .mip_level(upload.level)
                                    .base_array_layer(upload.layer)
                                    .layer_count(1),
                            )
                            .image_offset(vk::Offset3D {
                                x: o.x,
                                y: o.y + (y * bh) as i32,
                                z: o.z + z as i32,
                            })
                            .image_extent(vk::Extent3D {
                                width: e.width,
                                height,
                                depth: 1,
                            }),
                    });
                    y += block_rows;
                }
            }
            source_size = source_end;
            if o == vk::Offset3D::default() && e == mip {
                full.push((upload.layer * image.levels + upload.level) as usize);
            }
        }
        if chunks.is_empty() {
            return Ok(());
        }
        let handle = image.handle;
        let resident_handle = if let Some((buffer, offset)) = resident {
            let source = self.buffers.get(&buffer).ok_or(Error::Missing)?;
            if offset % 4 != 0
                || offset
                    .checked_add(source_size)
                    .is_none_or(|end| end > source.size)
            {
                return Err(Error::Memory);
            }
            Some(source.buffer)
        } else {
            None
        };
        let device = self.logical.device.clone();
        self.graphics
            .astc
            .prepare(&device, &self.logical.pipeline_cache)?;
        let decoder = &self.graphics.astc;
        let pipeline = decoder.pipeline;
        let layout = decoder.layout;
        let set_layout = decoder.descriptors;
        let cached = if resident.is_some() {
            self.graphics.astc.workspace.take()
        } else {
            None
        };
        let mut resources = match cached {
            Some(old) if old.buffers[0].size >= cap_input && old.buffers[1].size >= cap_output => {
                old
            }
            Some(old) => {
                // Grow both capacities monotonically. Pending command buffers
                // retain the old immutable set and buffers until completion.
                cap_input = cap_input.max(old.buffers[0].size);
                cap_output = cap_output.max(old.buffers[1].size);
                self.defer_release(move |device| old.destroy(device));
                Resources::default()
            }
            None => Resources::default(),
        };
        if resident.is_some() {
            cap_input = cap_input.next_power_of_two();
            cap_output = cap_output.next_power_of_two();
        }
        let reused = resources.set != vk::DescriptorSet::null();
        let allocated = (|| {
            if reused {
                return Ok(resources.set);
            }
            for (size, usage, flags) in [
                (
                    cap_input,
                    vk::BufferUsageFlags::TRANSFER_DST | vk::BufferUsageFlags::STORAGE_BUFFER,
                    vk::MemoryPropertyFlags::DEVICE_LOCAL,
                ),
                (
                    cap_output,
                    vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::STORAGE_BUFFER,
                    vk::MemoryPropertyFlags::DEVICE_LOCAL,
                ),
                (
                    TABLES.len() as u64,
                    vk::BufferUsageFlags::TRANSFER_DST | vk::BufferUsageFlags::STORAGE_BUFFER,
                    vk::MemoryPropertyFlags::DEVICE_LOCAL,
                ),
            ] {
                resources.buffers.push(Buffer::create(
                    &device,
                    &self.adapter.memory,
                    size,
                    usage,
                    flags,
                )?);
            }
            if resident.is_none() {
                resources.buffers.push(Buffer::create(
                    &device,
                    &self.adapter.memory,
                    source_size,
                    vk::BufferUsageFlags::TRANSFER_SRC,
                    vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
                )?);
                let mut offset = 0;
                for upload in uploads {
                    resources.buffers[3].upload(&device, offset, upload.bytes)?;
                    offset += upload.bytes.len() as u64;
                }
            }
            resources.pool = unsafe {
                device.create_descriptor_pool(
                    &vk::DescriptorPoolCreateInfo::default()
                        .max_sets(1)
                        .pool_sizes(&[vk::DescriptorPoolSize::default()
                            .ty(vk::DescriptorType::STORAGE_BUFFER)
                            .descriptor_count(3)]),
                    None,
                )
            }
            .map_err(|_| Error::Memory)?;
            let set = unsafe {
                device.allocate_descriptor_sets(
                    &vk::DescriptorSetAllocateInfo::default()
                        .descriptor_pool(resources.pool)
                        .set_layouts(&[set_layout]),
                )
            }
            .map_err(|_| Error::Memory)?[0];
            let infos: Vec<_> = resources.buffers[..3]
                .iter()
                .map(|buffer| {
                    vk::DescriptorBufferInfo::default()
                        .buffer(buffer.buffer)
                        .range(buffer.size)
                })
                .collect();
            let writes: Vec<_> = infos
                .iter()
                .enumerate()
                .map(|(i, info)| {
                    vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(i as u32)
                        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                        .buffer_info(std::slice::from_ref(info))
                })
                .collect();
            unsafe { device.update_descriptor_sets(&writes, &[]) };
            resources.set = set;
            Ok(set)
        })();
        let set = match allocated {
            Ok(set) => set,
            Err(error) => {
                resources.destroy(&device);
                return Err(error);
            }
        };

        let result = (|| {
            let command = self.begin_graphics()?;
            if let Some((buffer, offset)) = resident {
                self.note_buffer_ranges([(buffer, offset, source_size)])?;
            }
            // Includes earlier destination users and host-written immutable staging.
            super::super::command::memory_barrier(&device, command);
            let src = resident_handle.unwrap_or_else(|| resources.buffers[3].buffer);
            let blocks = resources.buffers[0].buffer;
            let pixels = resources.buffers[1].buffer;
            unsafe {
                if !resources.tables_ready {
                    device.cmd_update_buffer(command, resources.buffers[2].buffer, 0, &TABLES);
                }
                device.cmd_bind_pipeline(command, vk::PipelineBindPoint::COMPUTE, pipeline);
                device.cmd_bind_descriptor_sets(
                    command,
                    vk::PipelineBindPoint::COMPUTE,
                    layout,
                    0,
                    &[set],
                    &[],
                );
            }
            for (index, chunk) in chunks.iter().enumerate() {
                if index != 0 {
                    // Physical scratch reuse is queue ordered, never host waited.
                    barrier(
                        &device,
                        command,
                        vk::PipelineStageFlags2::COPY | vk::PipelineStageFlags2::COMPUTE_SHADER,
                        vk::AccessFlags2::TRANSFER_READ
                            | vk::AccessFlags2::TRANSFER_WRITE
                            | vk::AccessFlags2::SHADER_STORAGE_READ
                            | vk::AccessFlags2::SHADER_STORAGE_WRITE,
                        vk::PipelineStageFlags2::COPY | vk::PipelineStageFlags2::COMPUTE_SHADER,
                        vk::AccessFlags2::TRANSFER_WRITE | vk::AccessFlags2::SHADER_STORAGE_WRITE,
                    );
                }
                unsafe {
                    device.cmd_copy_buffer(
                        command,
                        src,
                        blocks,
                        &[vk::BufferCopy::default()
                            .src_offset(chunk.source + resident.map_or(0, |(_, offset)| offset))
                            .size(chunk.input)],
                    )
                };
                barrier(
                    &device,
                    command,
                    vk::PipelineStageFlags2::ALL_TRANSFER,
                    vk::AccessFlags2::TRANSFER_WRITE,
                    vk::PipelineStageFlags2::COMPUTE_SHADER,
                    vk::AccessFlags2::SHADER_STORAGE_READ,
                );
                let bx = chunk.width.div_ceil(bw);
                let by = chunk.height.div_ceil(bh);
                let params = [
                    0,
                    0,
                    chunk.width,
                    chunk.height,
                    bw,
                    bh,
                    bx,
                    bx * by,
                    u32::from(srgb),
                ];
                let mut push = [0u8; 36];
                for (bytes, value) in push.chunks_exact_mut(4).zip(params) {
                    bytes.copy_from_slice(&value.to_ne_bytes());
                }
                let bpw = if bw * bh <= 64 { 64 / (bw * bh) } else { 1 };
                unsafe {
                    device.cmd_push_constants(
                        command,
                        layout,
                        vk::ShaderStageFlags::COMPUTE,
                        0,
                        &push,
                    );
                    device.cmd_dispatch(command, bx.div_ceil(bpw), by, 1);
                }
                barrier(
                    &device,
                    command,
                    vk::PipelineStageFlags2::COMPUTE_SHADER,
                    vk::AccessFlags2::SHADER_STORAGE_WRITE,
                    vk::PipelineStageFlags2::COPY,
                    vk::AccessFlags2::TRANSFER_READ,
                );
                unsafe {
                    device.cmd_copy_buffer_to_image(
                        command,
                        pixels,
                        handle,
                        vk::ImageLayout::GENERAL,
                        &[chunk.copy],
                    )
                };
            }
            // Publishes the image to subsequent sampling, attachments or transfers.
            super::super::command::memory_barrier(&device, command);
            self.finish_graphics()
        })();
        if result.is_ok() && resident.is_some() {
            resources.tables_ready = true;
            static UPLOADS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            static REUSES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let count = UPLOADS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            let hits = REUSES.fetch_add(u64::from(reused), std::sync::atomic::Ordering::Relaxed)
                + u64::from(reused);
            if count.is_power_of_two() && count <= 65536 {
                eprintln!(
                    "vk: ASTC resident workspace uploads={count} reused={hits} input_capacity={} output_capacity={}; queue-ordered scratch and immutable descriptors/tables retained",
                    resources.buffers[0].size, resources.buffers[1].size
                );
            }
            // The entry barrier orders scratch reuse against all earlier
            // decoder copies/dispatches, even across submissions. No host wait.
            self.graphics.astc.workspace = Some(resources);
        } else {
            // CPU source staging and failed recordings still retire through
            // physical completion, never at the recording boundary.
            self.defer_release(move |device| resources.destroy(device));
        }
        result?;
        for index in full {
            self.graphics
                .images
                .get_mut(&id)
                .ok_or(Error::Missing)?
                .initialized[index] |= vk::ImageAspectFlags::COLOR;
        }
        Ok(())
    }
}
