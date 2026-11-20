//! Convert independent subresources into disjoint scratch slots, then copy
//! them together. Only full raw-to-native-image reads participate.
use super::{Target, Transfer, region::SCRATCH};
use ash::vk;
use std::sync::Arc;
use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};

impl Transfer {
    pub(super) fn append_full(&mut self, next: &mut Self, block: u64) -> bool {
        if self.packed_end == 0
            || !Arc::ptr_eq(&self.image.0, &next.image.0)
            || !Arc::ptr_eq(&self.raw, &next.raw)
        {
            return false;
        }
        let previous = self.chunks.last().unwrap().region;
        let c = &mut next.chunks[0];
        if (previous.level, previous.layer) >= (c.region.level, c.region.layer) {
            return false;
        }
        // Both the storage-word address and the Vulkan texel-block offset
        // must be aligned, including non-power-of-two texel sizes.
        let at = self.packed_end.next_multiple_of(4 * block);
        let end = at + u64::from(c.size);
        if end.next_multiple_of(4) > SCRATCH {
            return false;
        }
        let Target::Copy(copy) = &mut c.target else {
            unreachable!()
        };
        copy.buffer_offset = at;
        self.packed_end = end;
        self.hazard.start = self.hazard.start.min(next.hazard.start);
        self.hazard.end = self.hazard.end.max(next.hazard.end);
        self.chunks.append(&mut next.chunks);
        true
    }

    pub(super) fn record_full(&self, cmd: vk::CommandBuffer) {
        let image = &self.image.0;
        let d = &image.ctx.vk;
        let scratch = &self.workspace.scratch;
        let sync = |src, reads, dst, writes| {
            let barrier = [vk::MemoryBarrier2::default()
                .src_stage_mask(src)
                .src_access_mask(reads)
                .dst_stage_mask(dst)
                .dst_access_mask(writes)];
            unsafe {
                d.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().memory_barriers(&barrier),
                );
            }
        };
        let general = A::MEMORY_READ | A::MEMORY_WRITE;
        sync(
            P::ALL_COMMANDS,
            general,
            P::COMPUTE_SHADER | P::COPY,
            A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE | A::TRANSFER_WRITE,
        );
        let mut copies = Vec::with_capacity(self.chunks.len());
        self.workspace.bind_pipeline(cmd);
        for c in &self.chunks {
            let Target::Copy(copy) = c.target else {
                unreachable!()
            };
            self.workspace.addresses(
                cmd,
                &[c.raw_address, scratch.address + copy.buffer_offset, 0],
                [0; 2],
            );
            self.workspace.dispatch(cmd, c.push, c.size);
            copies.push(copy);
        }
        sync(
            P::COMPUTE_SHADER,
            A::SHADER_STORAGE_WRITE,
            P::COPY,
            A::TRANSFER_READ,
        );
        unsafe {
            d.cmd_copy_buffer_to_image(
                cmd,
                scratch.handle,
                image.handle,
                vk::ImageLayout::GENERAL,
                &copies,
            );
        }
        sync(
            P::COMPUTE_SHADER | P::COPY,
            A::SHADER_STORAGE_READ | A::TRANSFER_READ | A::TRANSFER_WRITE,
            P::ALL_COMMANDS,
            general,
        );
    }
}
