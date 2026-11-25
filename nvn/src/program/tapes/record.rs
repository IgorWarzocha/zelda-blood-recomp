//! Serialize a whole admitted sequence once. Later leases update only GPU inputs.
use super::super::{
    dependencies,
    images::Images,
    outputs::{Cause, Compare, Pending},
    rendering::{Command as CommandCut, Cut, Rendering},
    stream::Entry,
    timestamps::Batches,
};
use super::{
    Template,
    command::Command,
    data::{self, Patch, Table},
    facts::Facts,
    identity::Identity,
    plan::Kind,
};
use crate::{
    Error, commands::Op, context::Context, execute::DrawScope, generated::storage::Storage,
    hazards::Hazards, samples::Recording, timestamp::Engine,
};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};
use std::sync::Arc;

pub(super) fn record(
    ctx: &Arc<Context>,
    entries: &[Entry<'_>],
    input: Arc<Identity>,
    hash: u64,
    timestamps: Batches,
    engine: Option<Arc<Engine>>,
    draws: super::draws::Draws,
) -> Result<Template, Error> {
    let command = Command::new(ctx, draws.actions.as_ref().is_some_and(|actions| actions.explicit_draws() != 0))?;
    let cmd = command.buffer();
    let predicate = Storage::new(ctx, (input.gates.len() as u64 * 4).max(16), None)?;
    let conditional = ash::ext::conditional_rendering::Device::new(&ctx.instance, &ctx.vk);
    let owners = entries.iter().zip(&input.kinds).filter_map(|(entry, kind)| {
        if matches!(kind, Kind::NativeDraw { count: 1.., .. } | Kind::Draw { count: 1.., .. }) {
            let Op::Launch(launch) = entry.op else { unreachable!() };
            launch.samples.as_ref()
        } else {
            None
        }
    });
    let mut samples = Recording::new(owners, None)?;
    let entry = input.entry.entry(&ctx.caps);
    let buffer_stages = entry.as_ref().map_or(P::empty(), |entry| {
        entry.src_stage_mask | entry.dst_stage_mask
    });
    let mut outputs = Pending::retained(engine.as_ref(), buffer_stages);
    let mut tables = Vec::new();
    let mut rendering = Rendering::default();
    let mut dependencies = dependencies::Pending::default();
    let mut seen = Hazards::default();
    let mut images = Images::default();
    let mut buffers = [0; 4];
    let mut copies = [0; 5];
    let mut draw_index = 0;
    let mut published_reads = 0;
    let mut helper_wrote = false;
    let mut compare_engine = None;
    let mut precompares = input.compares.iter().peekable();
    let mut emitted = None;
    unsafe {
        ctx.vk
            .begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default())?;
        if let Some(preprocess) = command.preprocess() {
            ctx.vk
                .begin_command_buffer(preprocess, &vk::CommandBufferBeginInfo::default())?;
        }
    }
    if let Some(entry) = entry {
        data::memory(
            ctx,
            cmd,
            entry.src_stage_mask,
            entry.src_access_mask,
            entry.dst_stage_mask,
            entry.dst_access_mask,
        );
        buffers[0] = 1;
    }
    timestamps.begin(cmd);
    samples.reset(cmd);
    for (at, (entry, kind)) in entries.iter().zip(&input.kinds).enumerate() {
        let op = entry.op;
        if let Some(batch) = precompares.next_if(|batch| batch.head == at) {
            dependencies.before(op, ctx, cmd, &mut rendering);
            rendering.end(ctx, cmd, Cut::Command(CommandCut::Compare));
            let (table, owner) = super::compares::record(
                ctx, cmd, &input, entries, batch, predicate.address, buffer_stages,
            )?;
            tables.push(table);
            compare_engine.get_or_insert(owner);
            rendering.compare_preamble(batch.rows.len() as u64);
            buffers[1] += 2;
            emitted = Some(batch.rows.iter().copied().peekable());
            helper_wrote = true;
        }
        if emitted.as_mut().is_some_and(|rows| rows.next_if_eq(&at).is_some()) {
            dependencies.record(op);
            continue;
        }
        match kind {
            Kind::Dispatch { scope, flush, .. } => {
                let Op::Launch(launch) = op else {
                    unreachable!()
                };
                if *flush {
                    outputs.flush_retained(
                        ctx,
                        cmd,
                        &mut rendering,
                        &mut buffers,
                        Cause::Dispatch,
                        None,
                    )?;
                }
                dependencies.before(op, ctx, cmd, &mut rendering);
                rendering.end(ctx, cmd, Cut::Command(CommandCut::Dispatch));
                // Roots and the indirect location are baked into an ordinary
                // dispatch. Buffer dependency scopes follow canonical uses,
                // without retaining live dynamic ranges from adjacent draws.
                if !scope.scope.stages.is_empty() {
                    data::memory(
                        ctx,
                        cmd,
                        buffer_stages,
                        A::MEMORY_WRITE,
                        scope.scope.stages,
                        scope.scope.access,
                    );
                    buffers[1] += 1;
                }
                let [published, acquires, _] = images.launch(cmd, launch.image_uses(), false);
                published_reads += published;
                rendering.work[2] += acquires;
                launch.encode(cmd, DrawScope::Open, false, None, None, || Ok(()))?;
                helper_wrote |= scope.scope.write || *flush;
                dependencies.record(op);
            }
            Kind::NativeDraw { .. } => super::native::record(
                ctx, cmd, &entries[at..], kind, at, &predicate, buffer_stages,
                &mut outputs, &mut rendering, &mut dependencies, &mut images,
                &mut samples, &mut buffers, &mut published_reads,
                &mut helper_wrote, &mut tables, &mut compare_engine,
            )?,
            Kind::Draw {
                count,
                scope,
                gate,
                copy_gate,
                gate_flush,
                flush,
                ..
            } => {
                if *count == 0 {
                    draw_index += 1;
                    continue;
                }
                let launch = input.launch(entries, draw_index);
                let region = draw_index..draw_index + *count as usize;
                if *flush || *gate_flush {
                    let cause = if *gate_flush {
                        Cause::Gate
                    } else {
                        Cause::Draw
                    };
                    outputs.flush_retained(ctx, cmd, &mut rendering, &mut buffers, cause, None)?;
                    helper_wrote = true;
                }
                dependencies.before(op, ctx, cmd, &mut rendering);
                if *copy_gate {
                    rendering.end(ctx, cmd, Cut::Command(CommandCut::GateCopy));
                    let source = &entry.gate.unwrap().read().span;
                    let mirror = predicate.address + u64::from(gate.unwrap()) * 4;
                    let table = Table::new(
                        ctx,
                        &[
                            5,
                            source.buffer.address + source.offset,
                            mirror,
                            0,
                            0,
                            0,
                            0,
                            0,
                        ],
                        vec![Patch::Gate { entry: at, word: 1 }],
                    )?;
                    helper_before(ctx, cmd, buffer_stages);
                    let owner = entry.gate.unwrap().engine();
                    owner.record_batch(cmd, table.address(), 1);
                    compare_engine.get_or_insert_with(|| owner.clone());
                    tables.push(table);
                    helper_wrote = true;
                }
                if helper_wrote {
                    rendering.end(ctx, cmd, Cut::BufferDependency);
                    let mut dst = scope.scope.stages;
                    let mut reads = scope.scope.access;
                    if gate.is_some() {
                        dst |= P::CONDITIONAL_RENDERING_EXT;
                        reads |= A::CONDITIONAL_RENDERING_READ_EXT;
                    }
                    data::memory(
                        ctx,
                        cmd,
                        P::COMPUTE_SHADER | P::ALL_TRANSFER,
                        A::MEMORY_WRITE,
                        dst,
                        reads,
                    );
                    buffers[1] += 1;
                    helper_wrote = false;
                }
                let continuation = region
                    .clone()
                    .try_for_each(|i| rendering.continuation(input.launch(entries, i), &images));
                let continued = continuation.is_ok();
                if let Err(cut) = continuation {
                    rendering.end(ctx, cmd, cut);
                }
                for (offset, i) in region.clone().enumerate() {
                    let [published, scoped, removed] = images.launch(
                        cmd,
                        input.launch(entries, i).image_uses(),
                        continued || offset != 0,
                    );
                    published_reads += published;
                    rendering.work[2] += scoped;
                    rendering.work[3] += removed;
                }
                let heap = launch.resident_heap_identity();
                launch.begin_generated(cmd, continued, continued && rendering.same_heap(heap))?;
                samples.begin_draw(cmd, launch.samples.as_ref())?;
                if let Some(gate) = gate {
                    unsafe {
                        (conditional.fp().cmd_begin_conditional_rendering_ext)(
                            cmd,
                            &vk::ConditionalRenderingBeginInfoEXT::default()
                                .buffer(predicate.handle)
                                .offset(u64::from(*gate) * 4),
                        );
                    }
                }
                draws.actions.as_ref().unwrap().record(draw_index, cmd, command.preprocess());
                if gate.is_some() {
                    unsafe {
                        (conditional.fp().cmd_end_conditional_rendering_ext)(cmd);
                    }
                }
                samples.end_draw(cmd);
                for (offset, i) in region.enumerate() {
                    rendering.accept(
                        input.launch(entries, i),
                        DrawScope::from_continued(continued || offset != 0),
                        heap,
                    );
                }
                rendering.invalidate_draw_state();
                dependencies.record(op);
                draw_index += 1;
            }
            Kind::Timestamp(_) | Kind::Report(..) | Kind::Boundary(_) => {
                outputs.queue(
                    cmd,
                    op,
                    timestamps.for_source(entry.source),
                    &mut samples,
                    Some(at),
                )?;
            }
            Kind::Compare { gate, flush } => {
                let Op::Compare(comparison) = op else {
                    unreachable!()
                };
                let mirror = predicate.address + u64::from(*gate) * 4;
                let words = comparison.table_words(mirror);
                let fused = if *flush {
                    let compare =
                        (!dependencies.has_order()).then_some(Compare { entry: at, words });
                    outputs.flush_retained(
                        ctx,
                        cmd,
                        &mut rendering,
                        &mut buffers,
                        Cause::Compare,
                        compare,
                    )?
                } else {
                    false
                };
                helper_wrote = true;
                if fused {
                    dependencies.record(op);
                    continue;
                }
                dependencies.before(op, ctx, cmd, &mut rendering);
                rendering.end(ctx, cmd, Cut::Command(CommandCut::Compare));
                let table = Table::new(ctx, &words, vec![Patch::Compare { entry: at, word: 1 }])?;
                helper_before(ctx, cmd, buffer_stages);
                comparison.engine().record_batch(cmd, table.address(), 1);
                compare_engine.get_or_insert_with(|| comparison.engine().clone());
                tables.push(table);
                dependencies.record(op);
            }
            Kind::Barrier(_) => {
                let Op::Barrier(barrier) = op else {
                    unreachable!()
                };
                if barrier.global_scope() {
                    outputs.flush_retained(
                        ctx,
                        cmd,
                        &mut rendering,
                        &mut buffers,
                        Cause::Barrier,
                        None,
                    )?;
                }
                dependencies.queue(*barrier, ctx, cmd, &mut seen, &mut rendering);
            }
            Kind::Copy { flush, .. } | Kind::Fill { flush, .. } => {
                if *flush {
                    outputs.flush_retained(
                        ctx,
                        cmd,
                        &mut rendering,
                        &mut buffers,
                        Cause::Transfer,
                        None,
                    )?;
                }
                dependencies.before(op, ctx, cmd, &mut rendering);
                rendering.end(ctx, cmd, Cut::Command(CommandCut::BufferTransfer));
                data::memory(
                    ctx,
                    cmd,
                    buffer_stages,
                    A::MEMORY_WRITE,
                    P::ALL_TRANSFER,
                    A::TRANSFER_READ | A::TRANSFER_WRITE,
                );
                match op {
                    Op::Copy { src, dst, origin } => {
                        let regions = [vk::BufferCopy::default()
                            .src_offset(src.offset)
                            .dst_offset(dst.offset)
                            .size(src.len)];
                        unsafe {
                            ctx.vk.cmd_copy_buffer(
                                cmd,
                                src.buffer.handle,
                                dst.buffer.handle,
                                &regions,
                            );
                        }
                        copies[origin.stat_index()] += 1;
                    }
                    Op::Fill { dst, word } => unsafe {
                        ctx.vk
                            .cmd_fill_buffer(cmd, dst.buffer.handle, dst.offset, dst.len, *word);
                    },
                    _ => unreachable!(),
                }
                helper_wrote = true;
                dependencies.record(op);
            }
            Kind::ImageReplica { .. } => {
                let Op::CopyImage(copy) = op else {
                    unreachable!()
                };
                dependencies.before(op, ctx, cmd, &mut rendering);
                rendering.end(ctx, cmd, Cut::Command(CommandCut::ImageTransfer));
                copy.record(cmd);
                images.other_read(&copy.src);
                images.write(&copy.dst);
                dependencies.record(op);
            }
        }
    }
    outputs.flush_retained(ctx, cmd, &mut rendering, &mut buffers, Cause::Finish, None)?;
    dependencies.finish(ctx, cmd, &mut rendering);
    rendering.end(ctx, cmd, Cut::Finish);
    let releases = images
        .writes()
        .map(|surface| surface.0.shader_read_release())
        .collect::<Vec<_>>();
    if !releases.is_empty() {
        unsafe {
            ctx.vk.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().image_memory_barriers(&releases),
            );
        }
    }
    if let Some(preprocess) = command.preprocess() {
        // The only input is the tape's private host-published records/count.
        // No guest data or predicates are read by this companion.
        data::memory(
            ctx,
            preprocess,
            P::COMMAND_PREPROCESS_NV,
            A::COMMAND_PREPROCESS_WRITE_NV,
            P::DRAW_INDIRECT,
            A::INDIRECT_COMMAND_READ,
        );
        unsafe { ctx.vk.end_command_buffer(preprocess)? };
    }
    unsafe {
        ctx.vk.end_command_buffer(cmd)?;
    }
    let (image_writes, seed_images) = images.finish();
    let facts = Facts {
        samples: Arc::new(samples.finish()?),
        rendering: rendering.work,
        cuts: rendering.cuts,
        query: outputs.work,
        reports: outputs.report_work,
        dependencies: dependencies.work,
        copies,
        buffers,
        published_reads,
        writes: image_writes
            .map(|surface| Arc::downgrade(&surface.0))
            .collect(),
        seeds: seed_images.map(|surface| surface.downgrade()).collect(),
    };
    tables.extend(outputs.tables);
    let identity = input;
    // The driver does not expose its recorded command buffer allocation.
    // Keep that part an estimate, separate from charged buffer leases.
    let bytes = 16384 * (1 + u64::from(command.preprocess().is_some()))
        + std::mem::size_of::<Template>() as u64
        + identity.private_bytes()
        + predicate.leased_bytes()
        + draws.actions.as_ref().map_or(0, crate::generated::TapeActions::retained_bytes)
        + (tables.capacity() * std::mem::size_of::<Table>()) as u64
        + tables.iter().map(Table::bytes).sum::<u64>()
        + timestamps.retained_bytes()
        + facts.samples.slots.len() as u64 * 64
        + std::mem::size_of_val(facts.seeds.as_ref()) as u64;
    Ok(Template {
        command,
        preprocessed: false,
        physically_retired: false,
        identity,
        registry: Default::default(),
        facts,
        exact: None,
        timestamps,
        actions: draws.actions,
        tables,
        _predicate: predicate,
        _engine: engine,
        _compare_engine: compare_engine,
        hash,
        bytes,
        last_use: 0,
        protected: false,
    })
}

pub(super) fn helper_before(ctx: &Context, cmd: vk::CommandBuffer, stages: P) {
    data::memory(
        ctx,
        cmd,
        stages,
        A::MEMORY_WRITE,
        P::COMPUTE_SHADER,
        A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE,
    );
}
