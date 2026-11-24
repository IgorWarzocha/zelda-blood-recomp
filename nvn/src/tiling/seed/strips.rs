//! Bound transient storage independently of a whole image's exact coverage.
use super::{Part, TilingKernel, buffer};
use crate::{
    Error, Surface, TextureRegion,
    allocation::{Buffer, Span},
};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};

const BYTES: u32 = 16 << 20;

pub(super) fn split(
    region: TextureRegion,
    block_height: u32,
    push: [u32; 16],
    parts: &mut Vec<Part>,
) -> Option<u64> {
    let (row, rows) = (push[9], push[10]);
    let row_credit = BYTES / row;
    if row_credit == 0 {
        return None;
    }
    let mut needed = 0;
    let mut z = 0;
    while z < region.extent[2] {
        let depth = (region.extent[2] - z).min((row_credit / rows).max(1));
        let mut y = 0;
        while y < rows {
            let height = (rows - y).min(row_credit);
            let size = row * height * depth;
            needed = needed.max(u64::from(size).next_multiple_of(4));
            let mut part = region;
            let top = y * block_height;
            part.offset = [0, top, z];
            part.extent[1] = (height * block_height).min(region.extent[1] - top);
            part.extent[2] = depth;
            let mut push = push;
            push[7] = y;
            push[8] = z;
            push[10] = height;
            push[11] = size;
            parts.push(Part {
                region: part,
                push,
                scratch: 0,
                linear: None,
            });
            y += height;
        }
        z += depth;
    }
    Some(needed)
}

pub(super) fn record(
    surface: &Surface,
    cmd: vk::CommandBuffer,
    raw: &Span,
    scratch: &Buffer,
    kernel: &TilingKernel,
    parts: &[Part],
) -> Result<(), Error> {
    let image = &surface.0;
    let device = &image.ctx.vk;
    let sync = |size, src_stage, src_access, dst_stage, dst_access| {
        let barriers = [buffer(scratch.handle, 0, size)
            .src_stage_mask(src_stage)
            .src_access_mask(src_access)
            .dst_stage_mask(dst_stage)
            .dst_access_mask(dst_access)];
        unsafe {
            device.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().buffer_memory_barriers(&barriers),
            );
        }
    };
    kernel.bind(
        cmd,
        &[raw.buffer.address + raw.offset, scratch.address, 0],
        [0; 2],
    );
    let mut prior = 0u64;
    for part in parts.iter().filter(|part| part.linear.is_none()) {
        let copy = [part.region.prepare(surface)?.copy];
        let bytes = u64::from(part.push[11]).next_multiple_of(4);
        if prior != 0 {
            // Reuse only after the previous copy stops reading the scratch.
            sync(
                prior.min(bytes),
                P::COPY,
                A::TRANSFER_READ,
                P::COMPUTE_SHADER,
                A::SHADER_STORAGE_WRITE,
            );
        }
        kernel.dispatch(cmd, part.push, part.push[11]);
        sync(
            bytes,
            P::COMPUTE_SHADER,
            A::SHADER_STORAGE_WRITE,
            P::COPY,
            A::TRANSFER_READ,
        );
        unsafe {
            device.cmd_copy_buffer_to_image(
                cmd,
                scratch.handle,
                image.handle,
                vk::ImageLayout::GENERAL,
                &copy,
            );
        }
        prior = bytes;
    }
    Ok(())
}
