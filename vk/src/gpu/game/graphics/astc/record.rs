//! Record decoder work against its actual source, scratch and image hazards.
use super::{
    resources::{Resources, Source},
    tables::TABLES,
    upload::Chunk,
};
use crate::{
    Error,
    gpu::game::{GameRenderer, dependencies::Access},
};
use ash::vk;

impl GameRenderer {
    pub(super) fn record_astc_upload(
        &mut self,
        image: u64,
        [bw, bh]: [u32; 2],
        srgb: bool,
        chunks: &[Chunk],
        resident: Option<(u64, u64)>,
        source_size: u64,
        direct: Option<Source>,
        resources: &mut Resources,
    ) -> Result<(), Error> {
        let command = self.begin_graphics()?;
        if let Some((buffer, offset)) = resident {
            self.note_buffer_ranges([(buffer, offset, source_size)])?;
        }
        let set = self.astc_binding(resources, direct)?;
        let device = self.logical.device.clone();
        let pipeline = self.graphics.astc.pipeline;
        let layout = self.graphics.astc.layout;
        let handle = self.graphics.images[&image].handle;
        let compute = vk::PipelineStageFlags2::COMPUTE_SHADER;
        let copy = vk::PipelineStageFlags2::COPY;
        if !resources.tables_ready {
            self.order_accesses(
                command,
                vec![Access::private_buffer_range(
                    resources.tables.buffer,
                    0,
                    resources.tables.size,
                    vk::PipelineStageFlags2::ALL_TRANSFER,
                    true,
                )],
            );
            unsafe { device.cmd_update_buffer(command, resources.tables.buffer, 0, &TABLES) };
        }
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
        }
        for chunk in chunks {
            let source_offset = chunk.source + resident.map_or(0, |(_, offset)| offset);
            let source_access = if direct.is_some() {
                self.buffer_range_access(
                    resident.unwrap().0,
                    source_offset,
                    chunk.input,
                    compute,
                    false,
                )
            } else {
                let blocks = resources.blocks.as_ref().unwrap();
                let (source, access) = if let Some((id, _)) = resident {
                    (
                        self.buffers[&id].buffer,
                        self.buffer_range_access(id, source_offset, chunk.input, copy, false),
                    )
                } else {
                    let staging = resources.staging.as_ref().unwrap().buffer;
                    (
                        staging,
                        Access::private_buffer_range(
                            staging,
                            source_offset,
                            chunk.input,
                            copy,
                            false,
                        ),
                    )
                };
                self.order_accesses(
                    command,
                    vec![
                        access,
                        Access::private_buffer_range(blocks.buffer, 0, chunk.input, copy, true),
                    ],
                );
                unsafe {
                    device.cmd_copy_buffer(
                        command,
                        source,
                        blocks.buffer,
                        &[vk::BufferCopy::default()
                            .src_offset(source_offset)
                            .size(chunk.input)],
                    );
                }
                Access::private_buffer_range(blocks.buffer, 0, chunk.input, compute, false)
            };
            let output = u64::from(chunk.width) * u64::from(chunk.height) * 4;
            self.order_accesses(
                command,
                vec![
                    source_access,
                    Access::private_buffer_range(resources.pixels.buffer, 0, output, compute, true),
                    Access::private_buffer_range(
                        resources.tables.buffer,
                        0,
                        resources.tables.size,
                        compute,
                        false,
                    ),
                ],
            );
            let bx = chunk.width.div_ceil(bw);
            let by = chunk.height.div_ceil(bh);
            // Direct windows fit maxStorageBufferRange (u32); every block is
            // 16-byte aligned and the complete source extent was validated.
            let input_base =
                direct.map_or(0, |source| ((source_offset - source.offset) / 16) as u32);
            let params = [
                input_base,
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
                device.cmd_push_constants(command, layout, vk::ShaderStageFlags::COMPUTE, 0, &push);
                device.cmd_dispatch(command, bx.div_ceil(bpw), by, 1);
            }
            self.order_accesses(
                command,
                vec![
                    Access::private_buffer_range(resources.pixels.buffer, 0, output, copy, false),
                    self.texture_access(image, copy, true),
                ],
            );
            unsafe {
                device.cmd_copy_buffer_to_image(
                    command,
                    resources.pixels.buffer,
                    handle,
                    vk::ImageLayout::GENERAL,
                    &[chunk.copy],
                );
            }
        }
        self.finish_graphics()?;
        self.graphics.astc.stats.source(
            resident.is_some(),
            direct.is_some(),
            chunks.len() as u64,
            source_size,
        );
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Stats {
    uploads: u64,
    direct_chunks: u64,
    avoided_copy_bytes: u64,
    resident_fallbacks: u64,
    host_staged: u64,
    workspace_uploads: u64,
    workspace_reuses: u64,
}

impl Stats {
    fn source(&mut self, resident: bool, direct: bool, chunks: u64, bytes: u64) {
        self.uploads += 1;
        if direct {
            self.direct_chunks += chunks;
            self.avoided_copy_bytes += bytes;
        } else if resident {
            self.resident_fallbacks += 1;
        } else {
            self.host_staged += 1;
        }
        if self.uploads.is_power_of_two() {
            eprintln!(
                "vk.astc_source uploads={} direct_chunks={} avoided_copy_bytes={} resident_copy_fallbacks={} host_staged_uploads={}; recorded GPU paths, not physical completion",
                self.uploads,
                self.direct_chunks,
                self.avoided_copy_bytes,
                self.resident_fallbacks,
                self.host_staged
            );
        }
    }

    pub(super) fn workspace(&mut self, resources: &Resources, reused: bool) {
        self.workspace_uploads += 1;
        self.workspace_reuses += u64::from(reused);
        if self.workspace_uploads.is_power_of_two() && self.workspace_uploads <= 65536 {
            eprintln!(
                "vk: ASTC resident workspace uploads={} reused={} input_capacity={} output_capacity={}; queue-ordered scratch and immutable descriptors/tables retained",
                self.workspace_uploads,
                self.workspace_reuses,
                resources.input_capacity(),
                resources.pixels.size
            );
        }
    }
}
