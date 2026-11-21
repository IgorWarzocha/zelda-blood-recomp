//! Encode ordered native Vulkan commands and their in-list dependencies.
use super::{
    buffers,
    images::Images,
    rendering::{Cut, Rendering},
};
use crate::{Error, commands::Op, context::Context, hazards::Hazards, surface::Transfer};
use ash::vk;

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

pub(super) fn record_op<'a>(
    ctx: &Context,
    cmd: vk::CommandBuffer,
    op: &'a Op,
    seen: &mut Hazards,
    images: &mut Images,
    rendering: &mut Rendering<'a>,
    published_reads: &mut u64,
    buffer_work: &mut [u64; 4],
    samples: &mut crate::samples::Recording,
    before_execute: impl FnOnce(),
) -> Result<(), Error> {
    let uses = buffers::uses(op);
    let dependencies = seen.dependencies(&uses);
    let continuation = if let Op::Launch(launch) = op
        && launch.draw().is_some()
    {
        if dependencies.is_empty() {
            rendering.continuation(launch, images)
        } else {
            Err(Cut::BufferDependency)
        }
    } else {
        Err(Cut::Command)
    };
    let continue_rendering = continuation.is_ok();
    if let Err(cut) = continuation {
        rendering.end(ctx, cmd, cut);
    }
    synchronize_buffers(ctx, cmd, &dependencies, buffer_work);
    seen.record(&uses);
    if let Op::Launch(l) = op {
        let [published, scoped, removed] = images.launch(cmd, l.image_uses(), continue_rendering);
        *published_reads += published;
        rendering.work[2] += scoped;
        rendering.work[3] += removed;
        before_execute();
        l.encode(cmd, continue_rendering, || {
            samples.begin_draw(cmd, l.samples.as_ref())
        })?;
        samples.end_draw(cmd);
        if let Some(draw) = l.draw() {
            rendering.accept(draw, continue_rendering);
        }
        return Ok(());
    }
    before_execute();
    match op {
        Op::SampleBoundary(..) | Op::SampleReport(..) => {
            unreachable!("semantic output is scheduled")
        }
        Op::SampleReduce(reduction) => reduction.record(cmd),
        Op::Timestamp(_) => unreachable!("timestamp already encoded"),
        Op::Launch(_) => unreachable!("launch already encoded"),
        Op::Scene(scene) => {
            scene.record(cmd)?;
            scene.images(|surface, _, write| {
                if write {
                    images.write(surface.0.handle);
                } else {
                    images.other_read(surface.0.handle);
                }
            });
        }
        Op::TileTransfer(t) => {
            t.record(cmd);
            if t.to_image() {
                images.write(t.image().0.handle);
            } else {
                images.other_read(t.image().0.handle);
            }
        }
        Op::ReadBlocks(r) => {
            r.record(cmd);
            // This reads retained compressed blocks, not the decoded Vulkan image.
        }
        Op::Astc(d) => {
            d.record(cmd);
            images.write(d.image().0.handle);
        }
        Op::CopyImage(c) => {
            c.record(cmd);
            images.other_read(c.src.0.handle);
            images.write(c.dst.0.handle);
        }
        Op::Regions(r) => {
            r.record(cmd);
            if r.read {
                images.copy_read(r.image.0.handle);
            } else {
                images.write(r.image.0.handle);
            }
        }
        Op::Clear(c) => {
            let s = c.view.surface();
            let (stages, access) = c.destination();
            s.0.barrier(cmd, false, stages, access);
            images.write(s.0.handle);
            c.encode(cmd);
        }
        Op::ClearTexture(c) => {
            c.encode(cmd);
            images.write(c.surface.0.handle);
        }
        Op::InitializeImage(surface) => {
            surface.0.barrier(
                cmd,
                true,
                vk::PipelineStageFlags2::ALL_COMMANDS,
                vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE,
            );
            images.write(surface.0.handle);
        }
        Op::UploadImage(up) => {
            up.record(cmd);
            images.write(up.target.0.handle);
        }
        Op::Image(copy) => {
            copy.record(cmd, images.copied(copy.surface.0.handle));
            if copy.transfer == Transfer::Read {
                images.copy_read(copy.surface.0.handle);
            } else {
                images.write(copy.surface.0.handle);
            }
        }
        Op::Copy { src, dst } => {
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
        Op::Fill { dst, word } => unsafe {
            ctx.vk
                .cmd_fill_buffer(cmd, dst.buffer.handle, dst.offset, dst.len, *word)
        },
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

pub(super) fn synchronize_buffers(
    ctx: &Context,
    cmd: vk::CommandBuffer,
    dependencies: &[vk::BufferMemoryBarrier2<'_>],
    work: &mut [u64; 4],
) {
    if dependencies.is_empty() {
        return;
    }
    work[1] += 1;
    work[2] += dependencies.len() as u64;
    work[3] += dependencies.iter().map(|b| b.size).sum::<u64>();
    unsafe {
        ctx.vk.cmd_pipeline_barrier2(
            cmd,
            &vk::DependencyInfo::default().buffer_memory_barriers(dependencies),
        );
    }
}
