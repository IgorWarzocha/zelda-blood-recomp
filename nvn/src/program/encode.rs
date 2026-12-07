//! Encode ordered native Vulkan commands and their in-list dependencies.
use super::{
    buffers,
    execution_bytes::Capture,
    images::Images,
    rendering::{Command, Cut, Rendering},
    stream::SamplePolicy,
};
use crate::{
    Error, Surface, commands::Op, context::Context, draw::AttachmentClears, execute::DrawScope,
    hazards::Hazards, surface::Transfer,
};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};
use std::sync::Arc;

pub(super) struct FusedClears<'a> {
    pub(super) attachment: AttachmentClears,
    pub(super) surfaces: smallvec::SmallVec<[(&'a Surface, P, A); 4]>,
}

impl FusedClears<'_> {
    fn contains_surface(&self, handle: vk::Image) -> bool {
        self.surfaces.iter().any(|(s, _, _)| s.0.handle == handle)
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn record_op<'a>(
    ctx: &Arc<Context>,
    cmd: vk::CommandBuffer,
    op: &'a Op,
    seen: &mut Hazards,
    images: &mut Images,
    rendering: &mut Rendering<'a>,
    published_reads: &mut u64,
    buffer_work: &mut [u64; 4],
    samples: &mut crate::samples::Recording,
    sample_policy: SamplePolicy,
    coalesce_queries: bool,
    gate: Option<&crate::predicate::Gate>,
    open_stores: Option<crate::output::AttachmentStores>,
    load_clears: Option<&FusedClears<'a>>,
    captures: &mut Vec<Capture>,
    before_execute: impl FnOnce(),
) -> Result<(), Error> {
    let dependencies = if let Op::Launch(launch) = op
        && !launch.buffer_scope().scope.write
    {
        let mut barriers = smallvec::SmallVec::new();
        if !seen.is_read_only_stream() {
            launch.visit_buffer_uses(|use_| {
                seen.read_only_span(use_.span, use_.scope, &mut barriers);
            });
            if let Some(use_) = gate.and_then(|gate| gate.read_for(op)) {
                seen.read_only_span(&use_.span, use_.scope, &mut barriers);
            }
        }
        barriers
    } else if seen.is_read_only_stream() {
        smallvec::SmallVec::new()
    } else {
        let visit = |visit: &mut dyn FnMut(&crate::allocation::Span, crate::hazards::Scope)| {
            buffers::visit_execution(op, gate, &mut *visit);
            if let Some(use_) = gate.and_then(|gate| gate.read_for(op)) {
                visit(&use_.span, use_.scope);
            }
        };
        seen.access(visit)
    };
    let mut probe = match op {
        Op::Launch(launch) => launch.prepare_execution_probe(cmd),
        _ => None,
    };
    let capture = match (op, &mut probe) {
        (Op::Launch(launch), Some(probe)) => Capture::prepare(ctx, launch, probe, gate.is_some()),
        _ => None,
    };
    let inline_clear = if capture.is_none() && dependencies.is_empty() {
        match op {
            Op::Clear(c) => rendering.inline_clear(c),
            Op::ClearTexture(c) if gate.is_none() => rendering.inline_clear_texture(c),
            _ => None,
        }
    } else {
        None
    };
    let continuation = if capture.is_some() {
        Err(Cut::Command(Command::ImageTransfer))
    } else if inline_clear.is_some() {
        Ok(())
    } else if let Op::Launch(launch) = op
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
        samples.end_draw(cmd);
        rendering.end(ctx, cmd, cut);
    }
    synchronize_buffers(ctx, cmd, &dependencies, buffer_work);
    if let Op::Launch(l) = op {
        if !continue_rendering {
            images.publish_for_sampled_reads(cmd, l.image_uses());
        }
        if let Some(clears) = load_clears {
            debug_assert!(!continue_rendering);
            for (surface, stages, access) in &clears.surfaces {
                images.acquire_write(cmd, surface, *stages, *access);
            }
        }
        let [published, scoped, removed] = if let Some(clears) = load_clears {
            images.launch(
                cmd,
                l.image_uses().iter().filter(|u| {
                    !(u.attachment_only && clears.contains_surface(u.surface.0.handle))
                }),
                continue_rendering,
            )
        } else {
            images.launch(cmd, l.image_uses(), continue_rendering)
        };
        *published_reads += published;
        rendering.work[2] += scoped;
        rendering.work[3] += removed;
        before_execute();
        let scope = if reopen.is_some_and(|source| !images.written(source)) {
            DrawScope::ReopenRate
        } else {
            DrawScope::from_continued(continue_rendering)
        };
        let is_draw = l.draw().is_some();
        let runs_rate_convert = l
            .draw()
            .is_some_and(|d| d.rate.is_some() && scope == DrawScope::Open);
        let heap = l.resident_heap_identity();
        let same_heap = !runs_rate_convert && rendering.same_heap(heap);
        if let Some(capture) = &capture {
            capture.before(ctx, cmd);
        }
        let mut stores = open_stores.unwrap_or_else(|| l.attachment_stores());
        if let Some(clears) = load_clears {
            clears.attachment.apply_to_stores(&mut stores);
        }
        let compute_timing = if is_draw {
            if !continue_rendering && let Some(draw) = l.draw() {
                rendering.begin_rp_timing(ctx, cmd, draw);
            }
            None
        } else {
            rendering.begin_op_timing(ctx, cmd)
        };
        let reused = l.encode(
            cmd,
            scope,
            same_heap,
            is_draw.then(|| rendering.state_cache_mut()),
            gate,
            probe.as_ref(),
            stores,
            load_clears.map(|c| &c.attachment),
            || {
                if coalesce_queries {
                    let (owner, precise) = match sample_policy {
                        SamplePolicy::Skip => (None, false),
                        SamplePolicy::Binary => (l.samples.as_ref(), false),
                        SamplePolicy::Precise => (l.samples.as_ref(), true),
                    };
                    samples.ensure_draw(cmd, owner, precise, continue_rendering)
                } else {
                    let precise = sample_policy != SamplePolicy::Binary;
                    samples.begin_draw(cmd, l.samples.as_ref(), precise)
                }
            },
        )?;
        if let Some(start_q) = compute_timing {
            rendering.end_op_timing(
                ctx,
                cmd,
                start_q,
                "compute",
                super::pass_timing::format_compute_label(l),
                0,
            );
        }
        for (sum, value) in rendering.draw_commands_removed.iter_mut().zip(reused) {
            *sum += value;
        }
        if !coalesce_queries {
            samples.end_draw(cmd);
        }
        if is_draw {
            rendering.accept(l, scope, heap, stores);
        } else {
            rendering.invalidate_heap();
        }
        if l.reads_sampled_images() {
            images.note_sampled_read(l.shader_stages());
        }
        if let Some(capture) = capture {
            samples.end_draw(cmd);
            rendering.end(ctx, cmd, Cut::Command(Command::ImageTransfer));
            capture.after(ctx, cmd, images);
            captures.push(capture);
        }
        return Ok(());
    }
    before_execute();
    if gate.is_some_and(|gate| gate.transfer(cmd, op)) {
        rendering.invalidate_heap();
        return Ok(());
    }
    match op {
        Op::Compare(comparison) => {
            comparison.record(cmd);
            rendering.invalidate_heap();
        }
        Op::SampleBoundary(..) | Op::SampleReport(..) | Op::SampleReduce(_) => {
            unreachable!("semantic output is scheduled")
        }
        Op::Timestamp(_) => unreachable!("timestamp already encoded"),
        Op::Launch(_) => unreachable!("launch already encoded"),
        Op::Scene(scene) => {
            let timing = rendering.begin_op_timing(ctx, cmd);
            scene.record(cmd)?;
            if let Some(start_q) = timing {
                rendering.end_op_timing(
                    ctx,
                    cmd,
                    start_q,
                    "scene",
                    scene.phase_name().to_owned(),
                    0,
                );
            }
            rendering.invalidate_draw_state();
            scene.images(|surface, _, write| {
                if write {
                    images.write(surface);
                } else {
                    images.other_read(surface);
                }
            });
        }
        Op::TileTransfer(t) => {
            let timing = rendering.begin_op_timing(ctx, cmd);
            t.record(cmd);
            if let Some(start_q) = timing {
                rendering.end_op_timing(ctx, cmd, start_q, "tile", t.timing_label(), 0);
            }
            rendering.invalidate_heap();
            if t.to_image() {
                images.write_with(t.image(), P::COMPUTE_SHADER, A::SHADER_STORAGE_WRITE);
            } else {
                images.read_with(t.image(), P::COMPUTE_SHADER);
            }
        }
        Op::ReadBlocks(r) => {
            r.record(cmd);
            // This reads retained compressed blocks, not the decoded Vulkan image.
            images.seed(&r.image);
        }
        Op::Astc(d) => {
            d.record(cmd);
            rendering.invalidate_heap();
            images.write_with(d.image(), P::COMPUTE_SHADER, A::SHADER_STORAGE_WRITE);
        }
        Op::CopyImage(c) => {
            let timing = rendering.begin_op_timing(ctx, cmd);
            c.record(cmd);
            if let Some(start_q) = timing {
                rendering.end_op_timing(ctx, cmd, start_q, "img_copy", c.timing_label(), 0);
            }
            images.read_with(&c.src, P::COPY);
            images.write_with(&c.dst, P::COPY, A::TRANSFER_WRITE);
        }
        Op::Regions(r) => {
            r.record(cmd);
            if r.read {
                images.copy_read(&r.image);
            } else {
                images.write_with(&r.image, P::COPY, A::TRANSFER_WRITE);
            }
        }
        Op::Clear(c) => {
            let s = c.view.surface();
            let (stages, access) = c.destination(gate.is_some());
            if let Some(attachment) = inline_clear {
                let bounds = [vk::ClearRect::default()
                    .rect(c.area)
                    .base_array_layer(0)
                    .layer_count(c.layers)];
                if let Some(gate) = gate {
                    gate.execute(cmd, || unsafe {
                        ctx.vk.cmd_clear_attachments(
                            cmd,
                            std::slice::from_ref(&attachment),
                            &bounds,
                        );
                    });
                } else {
                    unsafe {
                        ctx.vk.cmd_clear_attachments(
                            cmd,
                            std::slice::from_ref(&attachment),
                            &bounds,
                        );
                    }
                }
                images.record_inline_attachment_write(s, stages, access);
            } else {
                images.acquire_write(cmd, s, stages, access);
                c.encode(cmd, gate);
            }
        }
        Op::ClearTexture(c) => {
            if let Some(attachment) = inline_clear {
                let bounds = [vk::ClearRect::default()
                    .rect(vk::Rect2D {
                        offset: vk::Offset2D { x: 0, y: 0 },
                        extent: vk::Extent2D {
                            width: c.region.extent[0],
                            height: c.region.extent[1],
                        },
                    })
                    .base_array_layer(0)
                    .layer_count(1)];
                unsafe {
                    ctx.vk
                        .cmd_clear_attachments(cmd, std::slice::from_ref(&attachment), &bounds);
                }
                let (stages, access) = c.attachment_destination();
                images.record_inline_attachment_write(&c.surface, stages, access);
            } else {
                c.encode(cmd);
                images.write_with(&c.surface, P::CLEAR, A::TRANSFER_WRITE);
            }
        }
        Op::ColorMask(c) => {
            let s = c.view.surface();
            images.acquire_write(
                cmd,
                s,
                P::COLOR_ATTACHMENT_OUTPUT,
                A::COLOR_ATTACHMENT_READ | A::COLOR_ATTACHMENT_WRITE,
            );
            c.encode(cmd, gate);
            rendering.invalidate_draw_state();
        }
        Op::StencilMask(c) => {
            let s = c.view.surface();
            images.acquire_write(
                cmd,
                s,
                P::EARLY_FRAGMENT_TESTS | P::LATE_FRAGMENT_TESTS,
                A::DEPTH_STENCIL_ATTACHMENT_READ | A::DEPTH_STENCIL_ATTACHMENT_WRITE,
            );
            c.encode(cmd, gate);
            rendering.invalidate_draw_state();
        }
        Op::InitializeImage(surface) => {
            surface.0.barrier_exact(
                cmd,
                true,
                P::NONE,
                A::NONE,
                crate::texture::image_all_stages(&ctx.caps),
                A::MEMORY_READ | A::MEMORY_WRITE,
            );
            images.initialize_undefined(surface);
        }
        Op::Image(copy) => {
            copy.record(cmd, images.copied(copy.surface.0.handle));
            if copy.transfer == Transfer::Read {
                images.copy_read(&copy.surface);
            } else {
                images.write_with(&copy.surface, P::COPY, A::TRANSFER_WRITE);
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
        Op::CopyRegions(copy) => copy.record(ctx, cmd),
        Op::EventSignal(signal) => {
            signal.record(cmd);
            rendering.invalidate_heap();
        }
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
    synchronize_buffers_with(ctx, cmd, dependencies, &[], work);
}

pub(super) fn synchronize_buffers_with(
    ctx: &Context,
    cmd: vk::CommandBuffer,
    dependencies: &[vk::BufferMemoryBarrier2<'_>],
    memory: &[vk::MemoryBarrier2<'_>],
    work: &mut [u64; 4],
) {
    if dependencies.is_empty() && memory.is_empty() {
        return;
    }
    work[1] += 1;
    work[2] += dependencies.len() as u64;
    work[3] += dependencies.iter().map(|b| b.size).sum::<u64>();
    unsafe {
        ctx.vk.cmd_pipeline_barrier2(
            cmd,
            &vk::DependencyInfo::default()
                .buffer_memory_barriers(dependencies)
                .memory_barriers(memory),
        );
    }
}
