//! Encode ordered native Vulkan commands and their in-list dependencies.
use super::{
    buffers,
    images::Images,
    rendering::{Command, Cut, Rendering},
};
use crate::{
    Error, commands::Op, context::Context, execute::DrawScope, hazards::Hazards, surface::Transfer,
};
use ash::vk;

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
    gate: Option<&crate::predicate::Gate>,
    before_execute: impl FnOnce(),
) -> Result<(), Error> {
    let uses = buffers::uses(op, gate);
    let predicate = gate
        .and_then(|gate| gate.read_for(op))
        .map(crate::hazards::Use::borrow);
    let dependencies = seen.dependencies_iter(uses.iter().chain(predicate));
    let continuation = if let Op::Launch(launch) = op
        && launch.draw().is_some()
    {
        if dependencies.is_empty() {
            rendering.continuation(launch, images)
        } else {
            Err(Cut::BufferDependency)
        }
    } else {
        Err(Cut::Command(Command::for_op(op)))
    };
    let continue_rendering = continuation.is_ok();
    let reopen = match (&continuation, op) {
        (Err(_), Op::Launch(l)) => rendering.reopen_rate(l, images),
        _ => None,
    };
    if let Err(cut) = continuation {
        rendering.end(ctx, cmd, cut);
    }
    synchronize_buffers(ctx, cmd, &dependencies, buffer_work);
    seen.record_iter(uses.iter().chain(predicate));
    if let Op::Launch(l) = op {
        let [published, scoped, removed] = images.launch(cmd, l.image_uses(), continue_rendering);
        *published_reads += published;
        rendering.work[2] += scoped;
        rendering.work[3] += removed;
        before_execute();
        let scope = if reopen.is_some_and(|source| !images.written(source)) {
            DrawScope::ReopenRate
        } else {
            DrawScope::from_continued(continue_rendering)
        };
        let heap = l.resident_heap_identity();
        let same_heap = continue_rendering && rendering.same_heap(heap);
        // This proof ends with the rendering instance, which excludes every
        // graphics helper and any dependency requiring an intervening command.
        let prior = rendering.prior_draw().filter(|_| continue_rendering);
        let reused = l.encode(cmd, scope, same_heap, prior, gate, || {
            samples.begin_draw(cmd, l.samples.as_ref())
        })?;
        for (sum, value) in rendering.draw_commands_removed.iter_mut().zip(reused) {
            *sum += value;
        }
        samples.end_draw(cmd);
        if l.draw().is_some() {
            rendering.accept(l, scope, heap);
        }
        return Ok(());
    }
    before_execute();
    if gate.is_some_and(|gate| gate.transfer(cmd, op)) {
        return Ok(());
    }
    match op {
        Op::Compare(comparison) => comparison.record(cmd),
        Op::SampleBoundary(..) | Op::SampleReport(..) => {
            unreachable!("semantic output is scheduled")
        }
        Op::SampleReduce(queries) => crate::samples::reduce(queries, cmd),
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
            c.encode(cmd, gate);
        }
        Op::ClearTexture(c) => {
            c.encode(cmd);
            images.write(c.surface.0.handle);
        }
        Op::ColorMask(c) => {
            let s = c.view.surface();
            s.0.barrier(
                cmd,
                false,
                vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                vk::AccessFlags2::COLOR_ATTACHMENT_READ | vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
            );
            images.write(s.0.handle);
            c.encode(cmd, gate);
        }
        Op::StencilMask(c) => {
            let s = c.view.surface();
            s.0.barrier(
                cmd,
                false,
                vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS
                    | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
                vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_READ
                    | vk::AccessFlags2::DEPTH_STENCIL_ATTACHMENT_WRITE,
            );
            images.write(s.0.handle);
            c.encode(cmd, gate);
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
        Op::Image(copy) => {
            copy.record(cmd, images.copied(copy.surface.0.handle));
            if copy.transfer == Transfer::Read {
                images.copy_read(copy.surface.0.handle);
            } else {
                images.write(copy.surface.0.handle);
            }
        }
        Op::Copy { src, dst, .. } => {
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
        Op::EventSignal(signal) => signal.record(cmd),
        Op::Fill { dst, word } => unsafe {
            ctx.vk
                .cmd_fill_buffer(cmd, dst.buffer.handle, dst.offset, dst.len, *word)
        },
        Op::Barrier(_) => unreachable!("semantic dependency is scheduled"),
        Op::HostRead(s) => crate::readback::host_visibility(ctx, cmd, s.span()),
        Op::HostRaw(_) => crate::readback::raw_visibility(ctx, cmd),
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
