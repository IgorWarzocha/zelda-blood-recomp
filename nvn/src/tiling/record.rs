use super::{Target, Transfer};
use ash::vk;
use vk::{AccessFlags2 as A, ImageLayout as L, PipelineStageFlags2 as P};

const ALL: P = P::ALL_COMMANDS;
const COPY: P = P::COPY;
const COMPUTE: P = P::COMPUTE_SHADER;
const CR: A = A::TRANSFER_READ;
const CW: A = A::TRANSFER_WRITE;
const SR: A = A::SHADER_STORAGE_READ;
const SW: A = A::SHADER_STORAGE_WRITE;

pub(super) fn buffer(
    handle: vk::Buffer,
    offset: u64,
    size: u64,
) -> vk::BufferMemoryBarrier2<'static> {
    vk::BufferMemoryBarrier2::default()
        .buffer(handle)
        .offset(offset)
        .size(size)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
}

impl Transfer {
    pub(super) fn raw_barrier(&self) -> vk::BufferMemoryBarrier2<'static> {
        let range = &self.hazard;
        buffer(self.raw.handle, range.start, range.end - range.start)
    }

    pub(super) fn image_barrier(&self) -> vk::ImageMemoryBarrier2<'static> {
        let region = self.chunks[0].region;
        vk::ImageMemoryBarrier2::default()
            .image(self.image.0.handle)
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(region.aspects)
                    .base_mip_level(region.level)
                    .level_count(1)
                    .base_array_layer(region.layer)
                    .layer_count(1),
            )
            .old_layout(L::GENERAL)
            .new_layout(L::GENERAL)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
    }

    pub fn record(&self, cmd: vk::CommandBuffer) {
        if self.packed_end != 0 && self.chunks.len() > 1 {
            return self.record_full(cmd);
        }
        let img = &self.image.0;
        let d = &img.ctx.vk;
        let scratch = self.workspace.scratch.handle;
        let general = A::MEMORY_READ | A::MEMORY_WRITE;
        let raw_access = if self.reverse { SR | SW } else { SR };
        let image_access = if self.reverse {
            CR
        } else if self.chunks.iter().any(|c| c.masked) {
            CR | CW
        } else {
            CW
        };
        let image = self.image_barrier();
        let before_image = [image
            .src_stage_mask(ALL)
            .src_access_mask(general)
            .dst_stage_mask(COPY)
            .dst_access_mask(image_access)];
        // This range orders device accesses. It grants no raw ownership and
        // does not change the exact transfer mask or publication footprint.
        let raw = self.raw_barrier();
        let before_raw = [raw
            .src_stage_mask(ALL)
            .src_access_mask(general)
            .dst_stage_mask(COMPUTE)
            .dst_access_mask(raw_access)];
        unsafe {
            d.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default()
                    .image_memory_barriers(&before_image)
                    .buffer_memory_barriers(&before_raw),
            );
        }
        if img.astc.is_none() {
            self.workspace.bind(cmd, &self.addresses, [0; 2]);
        }
        for c in &self.chunks {
            if let Target::Encoded {
                blocks,
                strides,
                decode,
            } = &c.target
            {
                let span = &blocks.span;
                let access = if self.reverse {
                    SR
                } else if c.masked {
                    SR | SW
                } else {
                    SW
                };
                let plane = buffer(span.buffer.handle, span.offset, span.len);
                let before = [plane
                    .src_stage_mask(ALL)
                    .src_access_mask(general)
                    .dst_stage_mask(COMPUTE)
                    .dst_access_mask(access)];
                unsafe {
                    d.cmd_pipeline_barrier2(
                        cmd,
                        &vk::DependencyInfo::default().buffer_memory_barriers(&before),
                    );
                }
                let mut addresses = self.addresses;
                addresses[1] = span.buffer.address + span.offset;
                self.workspace.bind(cmd, &addresses, *strides);
                self.workspace.dispatch(cmd, c.push, c.size);
                if let Some(decode) = decode {
                    decode.record(cmd);
                }
                continue;
            }
            let dense = buffer(scratch, 0, u64::from(c.size).next_multiple_of(4));
            let seed = self.reverse || c.masked;
            let prefix = [dense
                .src_stage_mask(COPY | COMPUTE)
                .src_access_mask(CR | CW | SR | SW)
                .dst_stage_mask(if seed { COPY } else { COMPUTE })
                .dst_access_mask(if seed { CW } else { SW })];
            unsafe {
                d.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().buffer_memory_barriers(&prefix),
                );
                if seed && let Target::Copy(copy) = &c.target {
                    d.cmd_copy_image_to_buffer(
                        cmd,
                        img.handle,
                        L::GENERAL,
                        scratch,
                        std::slice::from_ref(copy),
                    );
                    let filled = [dense
                        .src_stage_mask(COPY)
                        .src_access_mask(CW)
                        .dst_stage_mask(COMPUTE)
                        .dst_access_mask(if self.reverse { SR } else { SR | SW })];
                    d.cmd_pipeline_barrier2(
                        cmd,
                        &vk::DependencyInfo::default().buffer_memory_barriers(&filled),
                    );
                }
            }
            self.workspace.dispatch(cmd, c.push, c.size);
            let Target::Copy(copy) = &c.target else {
                unreachable!()
            };
            if !self.reverse {
                let linear = [dense
                    .src_stage_mask(COMPUTE)
                    .src_access_mask(SW)
                    .dst_stage_mask(COPY)
                    .dst_access_mask(CR)];
                let original = [image
                    .src_stage_mask(COPY)
                    .src_access_mask(CR)
                    .dst_stage_mask(COPY)
                    .dst_access_mask(CW)];
                unsafe {
                    d.cmd_pipeline_barrier2(
                        cmd,
                        &vk::DependencyInfo::default()
                            .buffer_memory_barriers(&linear)
                            .image_memory_barriers(&original[..usize::from(c.masked)]),
                    );
                    d.cmd_copy_buffer_to_image(
                        cmd,
                        scratch,
                        img.handle,
                        L::GENERAL,
                        std::slice::from_ref(copy),
                    );
                }
            }
        }
        let after_raw = [raw
            .src_stage_mask(COMPUTE)
            .src_access_mask(raw_access)
            .dst_stage_mask(ALL)
            .dst_access_mask(general)];
        let after_image = [image
            .src_stage_mask(COPY)
            .src_access_mask(image_access)
            .dst_stage_mask(ALL)
            .dst_access_mask(general)];
        unsafe {
            d.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default()
                    .image_memory_barriers(&after_image)
                    .buffer_memory_barriers(&after_raw),
            );
        }
    }
}
