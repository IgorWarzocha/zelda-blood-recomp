//! Encode ordered native Vulkan commands and their in-list dependencies.
use crate::{
    Error, commands::Op, context::Context, hazards::Hazards, surface::Transfer, timestamp::Batch,
};
use ash::vk;
use std::collections::HashMap;

fn dependency(
    ctx: &Context,
    cmd: vk::CommandBuffer,
    src: vk::PipelineStageFlags2,
    dst: vk::PipelineStageFlags2,
    src_access: vk::AccessFlags2,
    dst_access: vk::AccessFlags2,
) {
    let barrier = [vk::MemoryBarrier2::default()
        .src_stage_mask(src)
        .dst_stage_mask(dst)
        .src_access_mask(src_access)
        .dst_access_mask(dst_access)];
    unsafe {
        ctx.vk.cmd_pipeline_barrier2(
            cmd,
            &vk::DependencyInfo::default().memory_barriers(&barrier),
        )
    }
}

pub(super) fn record_op(
    ctx: &Context,
    cmd: vk::CommandBuffer,
    op: &Op,
    seen: &mut Hazards,
    images: &mut HashMap<vk::Image, Transfer>,
    published_reads: &mut u64,
    timestamps: Option<&Batch>,
    before_execute: impl FnOnce(),
) -> Result<(), Error> {
    if let Op::Timestamp(report) = op {
        before_execute();
        // Sample TOP before synchronization for the destination write.
        timestamps
            .expect("retained timestamp batch")
            .report(cmd, report);
        seen.record(&report.dst, true);
        return Ok(());
    }
    let conflict = match op {
        Op::ReadBlocks(r) => seen.conflicts(&r.target, true),
        Op::Astc(d) => {
            let mut hit = false;
            d.spans(|s| hit |= seen.conflicts(s, false));
            hit
        }
        Op::Regions(r) => seen.conflicts(&r.buffer, r.read),
        Op::Launch(l) => {
            let mut hit = false;
            l.spans(|s, w| hit |= seen.conflicts(s, w));
            hit
        }
        Op::Copy { src, dst } => seen.conflicts(src, false) || seen.conflicts(dst, true),
        Op::Fill { dst, .. } => seen.conflicts(dst, true),
        Op::Image(copy) => seen.conflicts(&copy.buffer, copy.transfer == Transfer::Read),
        Op::UploadImage(up) => seen.conflicts(&up.source, false),
        _ => false,
    };
    if conflict {
        let all = vk::PipelineStageFlags2::ALL_COMMANDS;
        let memory = vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE;
        dependency(ctx, cmd, all, all, memory, memory);
        seen.clear()
    }
    if let Op::Launch(l) = op {
        l.spans(|s, w| seen.record(s, w));
        l.image_dependencies(|s, w, shader_read| {
            let current = if w { Transfer::Write } else { Transfer::Read };
            let prior = images.get(&s.0.handle).copied();
            if shader_read && prior.is_none() {
                // The preceding native program releases its produced images
                // to shader reads on this single physical queue.
                *published_reads += 1;
                // Leave absent until a write or an explicit full acquire.
                // A subsequent transfer/attachment reader still needs its
                // own scope and cannot inherit shader-only visibility.
                return;
            }
            if prior != Some(Transfer::Read) || w {
                s.0.barrier(
                    cmd,
                    false,
                    vk::PipelineStageFlags2::ALL_COMMANDS,
                    if w {
                        vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE
                    } else {
                        vk::AccessFlags2::MEMORY_READ
                    },
                );
            }
            images.insert(s.0.handle, current);
        });
        before_execute();
        return l.encode(cmd);
    }
    before_execute();
    match op {
        Op::SampleBoundary(..) => {}
        Op::SampleReduce(reduction) => reduction.record(cmd),
        Op::Timestamp(_) => unreachable!("timestamp already encoded"),
        Op::Launch(_) => unreachable!("launch already encoded"),
        Op::Scene(scene) => {
            scene.record(cmd)?;
            scene.spans(|span| seen.record(span, false));
            scene.images(|surface, _, write| {
                images.insert(
                    surface.0.handle,
                    if write {
                        Transfer::Write
                    } else {
                        Transfer::Read
                    },
                );
            });
        }
        Op::TileTransfer(t) => {
            t.record(cmd);
            images.insert(
                t.image().0.handle,
                if t.to_image() {
                    Transfer::Write
                } else {
                    Transfer::Read
                },
            );
        }
        Op::ReadBlocks(r) => {
            seen.record(&r.target, true);
            r.record(cmd);
            images.insert(r.image.0.handle, Transfer::Read);
        }
        Op::Astc(d) => {
            d.spans(|s| seen.record(s, false));
            d.record(cmd);
            images.insert(d.image().0.handle, Transfer::Write);
        }
        Op::CopyImage(c) => {
            c.record(cmd);
            images.insert(c.src.0.handle, Transfer::Read);
            images.insert(c.dst.0.handle, Transfer::Write);
        }
        Op::Regions(r) => {
            seen.record(&r.buffer, r.read);
            r.record(cmd);
            images.insert(
                r.image.0.handle,
                if r.read {
                    Transfer::Read
                } else {
                    Transfer::Write
                },
            );
        }
        Op::Clear(c) => {
            let s = c.view.surface();
            s.0.barrier(
                cmd,
                false,
                vk::PipelineStageFlags2::ALL_GRAPHICS,
                vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE,
            );
            images.insert(s.0.handle, Transfer::Write);
            c.encode(cmd);
        }
        Op::ClearTexture(c) => {
            c.encode(cmd);
            images.insert(c.surface.0.handle, Transfer::Write);
        }
        Op::InitializeImage(surface) => {
            surface.0.barrier(
                cmd,
                true,
                vk::PipelineStageFlags2::ALL_COMMANDS,
                vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE,
            );
            images.insert(surface.0.handle, Transfer::Write);
        }
        Op::UploadImage(up) => {
            seen.record(&up.source, false);
            up.record(cmd);
            images.insert(up.target.0.handle, Transfer::Write);
        }
        Op::Image(copy) => {
            seen.record(&copy.buffer, copy.transfer == Transfer::Read);
            copy.record(cmd, images.insert(copy.surface.0.handle, copy.transfer));
        }
        Op::Copy { src, dst } => {
            seen.record(src, false);
            seen.record(dst, true);
            let region = [vk::BufferCopy {
                src_offset: src.offset,
                dst_offset: dst.offset,
                size: src.len,
            }];
            unsafe {
                ctx.vk
                    .cmd_copy_buffer(cmd, src.buffer.handle, dst.buffer.handle, &region)
            }
        }
        Op::Fill { dst, word } => {
            seen.record(dst, true);
            unsafe {
                ctx.vk
                    .cmd_fill_buffer(cmd, dst.buffer.handle, dst.offset, dst.len, *word)
            }
        }
        Op::Barrier => {
            let stages = vk::PipelineStageFlags2::ALL_COMMANDS;
            let access = vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE;
            dependency(ctx, cmd, stages, stages, access, access);
            seen.clear()
        }
        Op::HostRead(s) => crate::readback::host_visibility(ctx, cmd, s.span()),
        Op::HostRaw(spans) => crate::readback::raw_visibility(ctx, cmd, spans),
    }
    Ok(())
}
