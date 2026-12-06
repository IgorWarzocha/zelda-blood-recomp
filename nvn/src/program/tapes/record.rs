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
    identity::{Identity, Kind},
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
    copy_engine: Option<Arc<crate::predicate::Engine>>,
    prefer_secondary: bool,
) -> Result<Template, Error> {
    let has_preprocess = draws
        .actions
        .as_ref()
        .is_some_and(|actions| actions.explicit_draws() != 0);
    let secondary = prefer_secondary && !has_preprocess;
    let command = Command::new(ctx, has_preprocess, secondary)?;
    let cmd = command.buffer();
    let predicate = Storage::new(ctx, (input.gates.len() as u64 * 4).max(16))?;
    let conditional = ash::ext::conditional_rendering::Device::new(&ctx.instance, &ctx.vk);
    let policies = super::super::stream::sample_policies(entries);
    let group_policy = |at: usize, count: u32| -> super::super::stream::SamplePolicy {
        if policies.is_empty() {
            return super::super::stream::SamplePolicy::Skip;
        }
        let slice = &policies[at..at + count as usize];
        if slice
            .iter()
            .any(|&p| p == super::super::stream::SamplePolicy::Precise)
        {
            super::super::stream::SamplePolicy::Precise
        } else if slice
            .iter()
            .any(|&p| p == super::super::stream::SamplePolicy::Binary)
        {
            super::super::stream::SamplePolicy::Binary
        } else {
            super::super::stream::SamplePolicy::Skip
        }
    };
    let trailing_owners = {
        let mut active_counters = std::collections::HashSet::new();
        for (at, entry) in entries.iter().enumerate() {
            match entry.op {
                Op::Launch(l) => {
                    if let Some(owner) = &l.samples
                        && (policies.is_empty()
                            || policies[at] != super::super::stream::SamplePolicy::Skip)
                    {
                        active_counters.insert(owner.identity());
                    }
                }
                Op::SampleReport(owner, _) | Op::SampleBoundary(owner, _) => {
                    active_counters.remove(&owner.identity());
                }
                _ => {}
            }
        }
        active_counters
    };
    let owners = entries
        .iter()
        .zip(&input.kinds)
        .enumerate()
        .filter_map(|(at, (entry, kind))| {
            let query = kind.query()?;
            if query.head()
                && group_policy(at, query.count()) != super::super::stream::SamplePolicy::Skip
            {
                let Op::Launch(launch) = entry.op else {
                    unreachable!()
                };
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
    let mut seen = Hazards::scratch();
    let mut images = Images::default();
    let mut buffers = [0; 4];
    let mut copies = [0; 5];
    let mut draw_index = 0;
    let mut published_reads = 0;
    let mut helper_wrote = false;
    let mut compare_engine = copy_engine;
    let mut copy_table_addr = 0u64;
    let mut copy_slot = 0usize;
    if let Some((table, addr)) = super::compares::prepare_copies(ctx, entries, &input)? {
        copy_table_addr = addr;
        tables.push(table);
    }
    let mut precompares = input.compares.iter().peekable();
    let mut emitted = None;
    let inheritance = vk::CommandBufferInheritanceInfo::default();
    let begin_info = if secondary {
        vk::CommandBufferBeginInfo::default().inheritance_info(&inheritance)
    } else {
        vk::CommandBufferBeginInfo::default()
    };
    unsafe {
        ctx.vk.begin_command_buffer(cmd, &begin_info)?;
        if let Some(preprocess) = command.preprocess() {
            ctx.vk
                .begin_command_buffer(preprocess, &vk::CommandBufferBeginInfo::default())?;
        }
    }
    if !secondary && let Some(entry) = entry {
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
    samples.reset_for_tape(cmd, &trailing_owners);
    for (at, (entry, kind)) in entries.iter().zip(&input.kinds).enumerate() {
        let op = entry.op;
        if let Some(batch) = precompares.next_if(|batch| batch.head == at) {
            dependencies.before(op, ctx, cmd, &mut rendering);
            rendering.end(ctx, cmd, Cut::Command(CommandCut::Compare));
            let (table, owner) = super::compares::record(
                ctx,
                cmd,
                &input,
                entries,
                batch,
                predicate.address,
                buffer_stages,
            )?;
            tables.push(table);
            compare_engine.get_or_insert(owner);
            rendering.compare_preamble(batch.rows.len() as u64);
            buffers[1] += 2;
            emitted = Some(batch.rows.iter().copied().peekable());
            helper_wrote = true;
        }
        if emitted
            .as_mut()
            .is_some_and(|rows| rows.next_if_eq(&at).is_some())
        {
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
                let probe = launch.prepare_execution_probe(cmd);
                launch.encode(
                    cmd,
                    DrawScope::Open,
                    false,
                    None,
                    None,
                    probe.as_ref(),
                    crate::output::AttachmentStores::default(),
                    None,
                    || Ok(()),
                )?;
                rendering.invalidate_heap();
                helper_wrote |= scope.scope.write || *flush;
                dependencies.record(op);
            }
            Kind::NativeDraw { query, .. } => {
                let policy = if query.head() {
                    group_policy(at, query.count())
                } else {
                    policies
                        .get(at)
                        .copied()
                        .unwrap_or(super::super::stream::SamplePolicy::Skip)
                };
                super::native::record(
                    ctx,
                    cmd,
                    &entries[at..],
                    kind,
                    at,
                    &predicate,
                    buffer_stages,
                    &mut outputs,
                    &mut rendering,
                    &mut dependencies,
                    &mut images,
                    &mut samples,
                    policy,
                    &mut buffers,
                    &mut published_reads,
                    &mut helper_wrote,
                    &mut tables,
                    &mut compare_engine,
                )?
            }
            Kind::Draw {
                count,
                query,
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
                    let mirror = predicate.address + u64::from(gate.unwrap()) * 4;
                    let (table, owner) = super::compares::copy_gate(
                        ctx,
                        cmd,
                        entry.gate.unwrap(),
                        at,
                        mirror,
                        buffer_stages,
                    )?;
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
                let continued = query.prepare(
                    ctx,
                    cmd,
                    &entries[at..],
                    &mut rendering,
                    &mut images,
                    &mut published_reads,
                );
                let heap = launch.resident_heap_identity();
                let runs_rate_convert = launch
                    .draw()
                    .is_some_and(|d| d.rate.is_some() && !continued);
                launch.begin_generated(
                    cmd,
                    continued,
                    !runs_rate_convert && rendering.same_heap(heap),
                )?;
                let draw_policy = if query.head() {
                    group_policy(at, query.count())
                } else {
                    policies
                        .get(at)
                        .copied()
                        .unwrap_or(super::super::stream::SamplePolicy::Skip)
                };
                if draw_policy != super::super::stream::SamplePolicy::Skip {
                    query.begin(
                        cmd,
                        launch,
                        &mut samples,
                        draw_policy == super::super::stream::SamplePolicy::Precise,
                    )?;
                }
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
                draws
                    .actions
                    .as_ref()
                    .unwrap()
                    .record(draw_index, cmd, command.preprocess());
                if gate.is_some() {
                    unsafe {
                        (conditional.fp().cmd_end_conditional_rendering_ext)(cmd);
                    }
                }
                if draw_policy != super::super::stream::SamplePolicy::Skip {
                    query.end(cmd, &mut samples);
                }
                for (offset, i) in region.enumerate() {
                    let member = input.launch(entries, i);
                    rendering.accept(
                        member,
                        DrawScope::from_continued(continued || offset != 0),
                        heap,
                        member.attachment_stores(),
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
                super::compares::helper_before(ctx, cmd, buffer_stages);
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
            Kind::DynamicCopy { len, flush, origin } => {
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
                super::compares::record_copy(
                    ctx,
                    cmd,
                    compare_engine.as_ref().expect("dynamic copy engine"),
                    copy_table_addr,
                    &mut copy_slot,
                    *len,
                    buffer_stages,
                );
                rendering.invalidate_heap();
                copies[*origin] += 1;
                helper_wrote = true;
                dependencies.record(op);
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
                super::compares::record_transfer(ctx, cmd, op, buffer_stages, &mut copies);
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
                images.read_with(&copy.src, P::COPY);
                images.write_with(&copy.dst, P::COPY, A::TRANSFER_WRITE);
                dependencies.record(op);
            }
        }
    }
    outputs.flush_retained(ctx, cmd, &mut rendering, &mut buffers, Cause::Finish, None)?;
    dependencies.finish(ctx, cmd, &mut rendering);
    rendering.end(ctx, cmd, Cut::Finish);
    if !secondary {
        let releases = images.tail_releases();
        if !releases.is_empty() {
            unsafe {
                ctx.vk.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().image_memory_barriers(&releases),
                );
            }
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
    let bytes = crate::retirement::pressure::TAPE_PRIMARY_BYTES
        * (1 + u64::from(command.preprocess().is_some()))
        + std::mem::size_of::<Template>() as u64
        + identity.private_bytes()
        + predicate.leased_bytes()
        + draws
            .actions
            .as_ref()
            .map_or(0, crate::generated::TapeActions::retained_bytes)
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
