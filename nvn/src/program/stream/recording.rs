//! Record the original ordered stream into its physical command chain.
use super::{Prepared, Recorded, Stream, commands, commands::Chain, tapes, tiling};
use crate::{
    Error,
    commands::Op,
    context::Context,
    hazards::{BufferScope, Hazards},
    program::{
        buffers, compare_batch, dependencies,
        encode::record_op,
        images::Images,
        outputs,
        probe::Marks,
        rendering::{Command, Cut, Rendering},
        timestamps::Batches,
        window_trace,
    },
};
use ash::vk;
use std::sync::Arc;

pub(in crate::program) fn record<'a>(
    ctx: &Context,
    streams: impl Iterator<Item = Stream<'a>> + Clone,
    cmd: vk::CommandBuffer,
    timestamps: &Batches,
    marks: Option<Marks>,
    query_slots: Option<&[crate::samples::query::Query]>,
    allow_generated: bool,
) -> Result<Recorded, Error> {
    if allow_generated {
        return Err(Error::Invalid(
            "borrowed command cannot contain generated regions",
        ));
    }
    let prepared = Prepared::new(streams.clone(), false);
    let mut chain = Chain::new(ctx, Some(cmd), vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
    record_prepared(
        ctx,
        streams,
        &mut chain,
        timestamps,
        marks,
        query_slots,
        prepared,
    )
}

pub(in crate::program) fn record_owned<'a>(
    ctx: &Arc<Context>,
    streams: impl Iterator<Item = Stream<'a>> + Clone,
    mut prepared: Prepared<'a>,
    timestamps: &Batches,
    cache: Option<&Arc<tapes::Cache>>,
    tape_work: &mut [u64; tapes::WORK],
) -> Result<(commands::Commands, Recorded), Error> {
    if let Some(cache) = cache {
        prepared.retain(ctx, cache, tape_work)?;
    }
    let flags = if prepared.one_time {
        vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT
    } else if prepared.native.is_empty() {
        vk::CommandBufferUsageFlags::SIMULTANEOUS_USE
    } else {
        vk::CommandBufferUsageFlags::empty()
    };
    let mut chain = Chain::new(ctx, None, flags);
    let recorded = record_prepared(ctx, streams, &mut chain, timestamps, None, None, prepared)?;
    Ok((chain.finish(), recorded))
}

enum Boundary {
    Retained,
    Report(super::super::observation::PlannedReport),
}

fn record_prepared<'a>(
    ctx: &Context,
    streams: impl Iterator<Item = Stream<'a>> + Clone,
    chain: &mut Chain<'_>,
    timestamps: &Batches,
    marks: Option<Marks>,
    query_slots: Option<&[crate::samples::query::Query]>,
    prepared: Prepared<'a>,
) -> Result<Recorded, Error> {
    let Prepared {
        entries,
        native,
        report_cuts: planned,
        declined,
        refusals,
        ..
    } = prepared;
    let mut planned = planned.into_iter().peekable();
    let mut copy_work = [0; 5];
    let mut detile_work = crate::tiling::DetileWork::default();
    let mut depth_route_ids = Vec::new();
    let mut buffer_work = [0; 4];
    let mut published_reads = 0;
    let mut reader_releases = 0;
    let mut has_shaders = false;
    let mut scene = Vec::new();
    let mut window_writes = window_trace::Writes::default();
    for stream in streams {
        if let Some(extent) = stream.source.window_extent {
            for (seq, op) in stream.ops().enumerate() {
                window_writes.record(extent, seq, op);
            }
        }
    }
    let mut mark_index = 0;
    let mut at = 0;
    let mut retained = native.iter().peekable();
    let mut buffers = BufferScope::default();
    let query_owners = std::iter::from_fn(|| {
        while at < entries.len() {
            if let Some((range, _)) = retained.next_if(|(range, _)| range.start == at) {
                // The retained primary acquires its own original inputs when
                // this span actually executes in the physical command chain.
                at = range.end;
                continue;
            }
            let entry = entries[at];
            at += 1;
            has_shaders |= entry.gate.is_some() && crate::predicate::transfer::is_action(entry.op);
            match entry.op {
                Op::Launch(_) => has_shaders = true,
                Op::Scene(op) => scene.push(op.clone()),
                // This visit precedes detile-run grouping and includes every original member.
                Op::TileTransfer(transfer) if !transfer.route_ids().is_empty() => {
                    depth_route_ids.extend_from_slice(transfer.route_ids());
                }
                Op::Copy { origin, .. } => copy_work[origin.stat_index()] += 1,
                Op::CopyRegions(_) => {
                    copy_work[crate::commands::CopyOrigin::Helper.stat_index()] += 1
                }
                _ => {}
            }
            buffers.join(buffers::scope(entry.op, entry.gate));
            if let Some(use_) = entry.gate.and_then(|gate| gate.read_for(entry.op)) {
                buffers.add(&use_.span, use_.scope);
            }
            if let Op::Launch(launch) = entry.op
                && let Some(owner) = &launch.samples
            {
                return Some(owner);
            }
        }
        None
    });
    let mut samples = crate::samples::Recording::new(query_owners, query_slots)?;
    let mut leases = Vec::with_capacity(native.len());
    let mut native = native.into_iter().peekable();
    let mut outputs = outputs::Pending::default();
    let mut dependencies = dependencies::Pending::default();
    let mut seen = Hazards::default();
    let mut images = Images::default();
    let mut rendering = Rendering::ordinary(marks.is_none());
    let batches = if marks.is_none() {
        compare_batch::Batch::plan(&entries)
    } else {
        Vec::new()
    };
    let mut batches = batches.iter().peekable();
    let mut emitted = None;
    let mut report_cuts = Vec::new();
    let mut entry_index = 0;
    let mut first_segment = true;
    let mut native_work = [0; 10];
    native_work[5] = u64::from(native.peek().is_none());
    let mut generated_work = declined;
    // External visibility needs only the admitted consumer domains. Exact
    // ranges still govern every internal hazard and original report cut.
    let entry_barrier = buffers.entry(&ctx.caps);
    buffer_work[0] = u64::from(entry_barrier.is_some());
    loop {
        let boundary = chain.segment(|cmd| {
            if first_segment {
                if let Some(marks) = marks {
                    marks.begin(ctx, cmd);
                }
                if let Some(barrier) = &entry_barrier {
                    unsafe {
                        ctx.vk.cmd_pipeline_barrier2(
                            cmd,
                            &vk::DependencyInfo::default()
                                .memory_barriers(std::slice::from_ref(barrier)),
                        );
                    }
                }
                timestamps.begin(cmd);
                samples.reset(cmd);
                first_segment = false;
            }
            while entry_index < entries.len() {
                let entry = entries[entry_index];
                let op = entry.op;
                let timestamps = timestamps.for_source(entry.source);
                if let Some((range, _)) = native.peek().filter(|(r, _)| r.start == entry_index) {
                    let draws = &entries[range.clone()];
                    if let Some(cause) = draws
                        .iter()
                        .find_map(|entry| outputs.before(entry.op, entry.gate))
                    {
                        outputs.flush(
                            ctx,
                            cmd,
                            &mut seen,
                            &mut rendering,
                            &mut buffer_work,
                            cause,
                            None,
                        )?;
                    }
                    dependencies.before(op, ctx, cmd, &mut rendering);
                    rendering.end(ctx, cmd, Cut::Command(Command::IslandEntry));
                    // The tape's retained entry barrier publishes these exact
                    // read stages. Keep their original ranges for subsequent
                    // write-after-read hazards, without rebuilding barriers.
                    for entry in draws {
                        let Op::Launch(launch) = entry.op else {
                            unreachable!()
                        };
                        for use_ in launch.buffer_uses() {
                            seen.acquired_read(use_.span, use_.scope);
                        }
                        if let Some(gate) = entry.gate {
                            seen.acquired_read(
                                &gate.read().span,
                                crate::hazards::Scope::new(
                                    vk::PipelineStageFlags2::COMPUTE_SHADER,
                                    vk::AccessFlags2::SHADER_STORAGE_READ,
                                    false,
                                ),
                            );
                        }
                        // Changing shader images can follow an opaque writer
                        // in this outer stream. Fixed attachment effects and
                        // all internal transitions belong to the tape body.
                        images.launch(
                            cmd,
                            launch
                                .image_uses()
                                .iter()
                                .filter(|use_| !use_.attachment_only),
                            false,
                        );
                    }
                    dependencies.record(op);
                    entry_index = range.end;
                    return Ok(Some(Boundary::Retained));
                }
                if let Some(batch) = batches.next_if(|batch| batch.head == entry_index) {
                    dependencies.before(op, ctx, cmd, &mut rendering);
                    rendering.end(ctx, cmd, Cut::Command(Command::Compare));
                    outputs.reports.push(batch.record(
                        ctx,
                        cmd,
                        &entries,
                        &mut seen,
                        &mut buffer_work,
                    )?);
                    rendering.compare_preamble(batch.rows.len() as u64);
                    emitted = Some(batch.rows.iter().copied().peekable());
                }
                let moved = emitted
                    .as_mut()
                    .is_some_and(|rows| rows.next_if_eq(&entry_index).is_some());
                entry_index += 1;
                if moved {
                    dependencies.record(op);
                    continue;
                }
                let mut ops = entries[entry_index..]
                    .iter()
                    .take_while(|next| next.source == entry.source && !next.report_cut)
                    .map(|next| next.op)
                    .peekable();
                let semantic = matches!(
                    op,
                    Op::Timestamp(_) | Op::SampleReport(..) | Op::SampleBoundary(..)
                );
                if let Op::Barrier(barrier) = op {
                    if barrier.global_scope() {
                        outputs.flush(
                            ctx,
                            cmd,
                            &mut seen,
                            &mut rendering,
                            &mut buffer_work,
                            outputs::Cause::Barrier,
                            None,
                        )?;
                    }
                    if let Some(marks) = marks {
                        marks.after_outputs(ctx, cmd, mark_index);
                        marks.ready(ctx, cmd, mark_index);
                    }
                    dependencies.queue(*barrier, ctx, cmd, &mut seen, &mut rendering);
                } else if semantic {
                    if let Some(marks) = marks {
                        marks.after_outputs(ctx, cmd, mark_index);
                        marks.ready(ctx, cmd, mark_index);
                    }
                    outputs.queue(cmd, op, timestamps, &mut samples, None)?;
                } else {
                    if let Some(cause) = outputs.before(op, entry.gate) {
                        // The row reads the exact original operands after the
                        // report shader's intra-dispatch buffer dependency.
                        // Scoped guest order and diagnostic endpoints still
                        // require the original separate compare position.
                        let compare = (matches!(cause, outputs::Cause::Compare)
                            && marks.is_none()
                            && !entry.report_cut
                            && !dependencies.has_order())
                        .then_some(op);
                        if outputs.flush(
                            ctx,
                            cmd,
                            &mut seen,
                            &mut rendering,
                            &mut buffer_work,
                            cause,
                            compare,
                        )? {
                            dependencies.record(op);
                            continue;
                        }
                    }
                    if let Some(marks) = marks {
                        marks.after_outputs(ctx, cmd, mark_index);
                    }
                    dependencies.before(op, ctx, cmd, &mut rendering);
                    // Per-operation endpoint samples deliberately cut the run.
                    // Ordinary physical program stamps preserve the grouped path.
                    if marks.is_none()
                        && !entry.report_cut
                        && let Some(run) = tiling::select(op, &mut ops, &outputs)
                    {
                        rendering.end(ctx, cmd, Cut::Command(Command::ImageTransfer));
                        entry_index += run.len() - 1;
                        tiling::record(run, cmd, &mut seen, &mut images, &mut detile_work);
                        dependencies.record(op);
                        continue;
                    }
                    if matches!(op, Op::SampleReduce(_)) {
                        if let Some(marks) = marks {
                            marks.ready(ctx, cmd, mark_index);
                        }
                        outputs.queue(cmd, op, None, &mut samples, None)?;
                        // Issued slots must be copied before a following native
                        // command resets them, even without a counter reader.
                        outputs.flush(
                            ctx,
                            cmd,
                            &mut seen,
                            &mut rendering,
                            &mut buffer_work,
                            outputs::Cause::AliasOrOpaque,
                            None,
                        )?;
                    } else {
                        record_op(
                            ctx,
                            cmd,
                            op,
                            &mut seen,
                            &mut images,
                            &mut rendering,
                            &mut published_reads,
                            &mut buffer_work,
                            &mut samples,
                            entry.gate,
                            || {
                                if let Some(marks) = marks {
                                    marks.ready(ctx, cmd, mark_index);
                                }
                            },
                        )?;
                    }
                    dependencies.record(op);
                }
                if entry.report_cut {
                    let cut = planned.next_if(|cut| cut.entry == entry_index - 1).ok_or(
                        Error::Invalid("recorded observation lost its whole publication interval"),
                    )?;
                    // The host point publishes only these demanded spans.
                    // Disjoint reports keep their original samples, owners
                    // and hazards for the next consumer or final tail.
                    if cut.observes(&outputs) {
                        outputs.flush(
                            ctx,
                            cmd,
                            &mut seen,
                            &mut rendering,
                            &mut buffer_work,
                            outputs::Cause::Observation,
                            None,
                        )?;
                    }
                    dependencies.finish(ctx, cmd, &mut rendering);
                    rendering.end(ctx, cmd, Cut::Command(Command::Observation));
                    return Ok(Some(Boundary::Report(cut)));
                }
                if let Some(marks) = marks {
                    marks.end(ctx, cmd, mark_index);
                    mark_index += 1;
                }
            }
            outputs.flush(
                ctx,
                cmd,
                &mut seen,
                &mut rendering,
                &mut buffer_work,
                outputs::Cause::Finish,
                None,
            )?;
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
            reader_releases += releases.len() as u64;
            if let Some(marks) = marks {
                marks.finish(ctx, cmd);
            }
            Ok(None)
        })?;
        match boundary {
            None => break,
            Some(Boundary::Report(cut)) => {
                report_cuts.push(cut.recorded(chain.command_count()));
                continue;
            }
            Some(Boundary::Retained) => {}
        }
        let (_, product) = native.next().unwrap();
        chain.retained(&product);
        let recorded = product.recorded;
        samples.adopt(&recorded.samples)?;
        for surface in &recorded.writes {
            images.initialize(surface);
        }
        for surface in &recorded.seed_images {
            images.seed(surface);
        }
        has_shaders |= recorded.has_shaders;
        for (sum, value) in native_work.iter_mut().zip(recorded.native_work) {
            *sum += value;
        }
        for (sum, value) in generated_work.iter_mut().zip(recorded.generated_work) {
            *sum += value;
        }
        for (sum, value) in rendering.work.iter_mut().zip(recorded.rendering_work) {
            *sum += value;
        }
        for (sum, value) in rendering.cuts.iter_mut().zip(recorded.rendering_cuts) {
            *sum += value;
        }
        for (sum, value) in buffer_work.iter_mut().zip(recorded.buffer_work) {
            *sum += value;
        }
        published_reads += recorded.published_reads;
        reader_releases += recorded.reader_releases;
        rendering.finished_region();
        leases.push(product.lease);
    }
    let (writes, seed_images) = images.finish();
    let samples = Arc::new(samples.finish()?);
    Ok(Recorded {
        samples,
        tapes: leases,
        generated_work,
        generated_refusals: refusals,
        native_work,
        rendering_work: rendering.work,
        rendering_cuts: rendering.cuts,
        draw_commands_removed: rendering.draw_commands_removed,
        query_work: outputs.work,
        report_work: outputs.report_work,
        reports: outputs.reports,
        report_cuts,
        dependency_work: dependencies.work,
        copy_work,
        detile_work,
        depth_route_ids: depth_route_ids.into_boxed_slice(),
        buffer_work,
        writes: writes.collect(),
        seed_images: seed_images.collect(),
        has_shaders,
        scene,
        window_writes,
        published_reads,
        reader_releases,
    })
}
