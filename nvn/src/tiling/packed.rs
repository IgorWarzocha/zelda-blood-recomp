//! Full regions share disjoint scratch slots and one image transfer.
use super::{Target, Transfer, record::buffer};
use ash::vk;
use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};

impl Transfer {
    pub(super) fn record_packed(&self, cmd: vk::CommandBuffer) {
        if !self.reverse {
            return super::detile_run::record_packed(self, cmd);
        }
        let copies: Vec<_> = self
            .chunks
            .iter()
            .map(|c| match c.target {
                Target::Copy(copy) => copy,
                Target::Encoded { .. } => unreachable!(),
            })
            .collect();
        self.record_export(cmd, &copies);
    }

    fn dispatch_packed(&self, cmd: vk::CommandBuffer, copies: &[vk::BufferImageCopy]) {
        self.workspace.bind_pipeline(cmd);
        for (c, copy) in self.chunks.iter().zip(copies) {
            self.workspace.addresses(
                cmd,
                &[
                    c.raw_address,
                    self.workspace.scratch.address + copy.buffer_offset,
                    0,
                ],
                [0; 2],
            );
            self.workspace.dispatch(cmd, c.push, c.size);
        }
    }

    fn record_export(&self, cmd: vk::CommandBuffer, copies: &[vk::BufferImageCopy]) {
        const COPY: P = P::COPY;
        const COMPUTE: P = P::COMPUTE_SHADER;
        const ALL: P = P::ALL_COMMANDS;
        const CR: A = A::TRANSFER_READ;
        const CW: A = A::TRANSFER_WRITE;
        const SR: A = A::SHADER_STORAGE_READ;
        const SW: A = A::SHADER_STORAGE_WRITE;
        let image = &self.image.0;
        let d = &image.ctx.vk;
        let scratch = self.workspace.scratch.handle;
        let dense = buffer(scratch, 0, self.packed_end);
        let image_barrier = self.image_barrier();
        let general = A::MEMORY_READ | A::MEMORY_WRITE;
        let scopes = |barrier: vk::BufferMemoryBarrier2<'static>, src, read, dst, write| {
            barrier
                .src_stage_mask(src)
                .src_access_mask(read)
                .dst_stage_mask(dst)
                .dst_access_mask(write)
        };
        let sync = |buffers: &[_], images: &[_]| unsafe {
            d.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default()
                    .buffer_memory_barriers(buffers)
                    .image_memory_barriers(images),
            )
        };
        let mut raw = self
            .raw_barriers()
            .map(|r| scopes(r, ALL, general, COMPUTE, SW))
            .collect::<Vec<_>>();
        raw.push(scopes(dense, COPY | COMPUTE, CR | CW | SR | SW, COPY, CW));
        sync(
            &raw,
            &[image_barrier
                .src_stage_mask(ALL)
                .src_access_mask(general)
                .dst_stage_mask(COPY)
                .dst_access_mask(CR)],
        );
        unsafe {
            d.cmd_copy_image_to_buffer(
                cmd,
                image.handle,
                vk::ImageLayout::GENERAL,
                scratch,
                copies,
            );
        }
        sync(&[scopes(dense, COPY, CW, COMPUTE, SR)], &[]);
        self.dispatch_packed(cmd, copies);
        raw.pop();
        for r in &mut raw {
            *r = scopes(*r, COMPUTE, SW, ALL, general);
        }
        sync(
            &raw,
            &[image_barrier
                .src_stage_mask(COPY)
                .src_access_mask(CR)
                .dst_stage_mask(ALL)
                .dst_access_mask(general)],
        );
    }
}
