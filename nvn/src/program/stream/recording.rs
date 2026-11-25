//! Record the original ordered stream into its physical command chain.
use super::*;

enum Boundary {
    Retained,
    Report(usize),
}

pub(super) fn record_prepared<'a>(
    ctx: &Context,
    streams: impl Iterator<Item = Stream<'a>> + Clone,
    chain: &mut Chain<'_>,
    timestamps: &crate::program::timestamps::Batches,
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
    let mut summary = Summary::default();
    let mut buffer_uses = Uses::default();
    for stream in streams.clone() {
        summary.collect(stream, &mut buffer_uses);
    }
    // Acquire the original combined external inputs once. Report observations
    // retain this same physical owner, query lease and exact hazard history;
    // only their completed output position can be observed before the tail.
    let mut mark_index = 0;
    // Only an ordinary unpredicated primary owns the adjacent-scope proof.
    let mut rate_reopens = native.is_empty() && marks.is_none();
    let mut at = 0;
    let mut retained = native.iter().peekable();
    let query_owners = std::iter::from_fn(|| {
        while at < entries.len() {
            if let Some((range, _)) = retained.next_if(|(range, _)| range.start == at) {
                at = range.end;
                continue;
            }
            let entry = entries[at];
            at += 1;
            rate_reopens &= entry.gate.is_none();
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
    let mut rendering = Rendering::ordinary(rate_reopens);
    let batches = if marks.is_none() {
        compare_batch::Batch::plan(&entries)
    } else {
        Vec::new()
    };
    let mut batches = batches.iter().peekable();
    let mut emitted = None;
    let mut compare_tables = Vec::new();
    let mut report_cuts = Vec::new();
    let mut entry_index = 0;
    let mut first_segment = true;
    let mut native_work = [0; 10];
    native_work[5] = u64::from(native.peek().is_none());
    let mut generated_work = declined;
    let entry_barriers = access::entry(&buffer_uses.finish(), &ctx.caps);
    summary.buffer_work[0] = entry_barriers.len() as u64;
    loop {
        let boundary = chain.segment(|cmd| {
            if first_segment {
                if let Some(marks) = marks {
                    marks.begin(ctx, cmd);
                }
                if !entry_barriers.is_empty() {
                    unsafe {
                        ctx.vk.cmd_pipeline_barrier2(
                            cmd,
                            &vk::DependencyInfo::default().buffer_memory_barriers(&entry_barriers),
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
                            &mut summary.buffer_work,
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
                    compare_tables.push(batch.record(
                        ctx,
                        cmd,
                        &entries,
                        &mut seen,
                        &mut summary.buffer_work,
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
                            &mut summary.buffer_work,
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
                    outputs.queue(cmd, op, timestamps, &mut samples)?;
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
                            &mut summary.buffer_work,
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
                        summary.detile_work[0] += 1;
                        summary.detile_work[1] += run.len() as u64;
                        entry_index += run.len() - 1;
                        tiling::record(run, cmd, &mut seen, &mut images);
                        dependencies.record(op);
                        continue;
                    }
                    record_op(
                        ctx,
                        cmd,
                        op,
                        &mut seen,
                        &mut images,
                        &mut rendering,
                        &mut summary.published_reads,
                        &mut summary.buffer_work,
                        &mut samples,
                        entry.gate,
                        || {
                            if let Some(marks) = marks {
                                marks.ready(ctx, cmd, mark_index);
                            }
                        },
                    )?;
                    dependencies.record(op);
                }
                if entry.report_cut {
                    // Resolve every original prefix output before its fault
                    // snapshot and host release, including deferred reports.
                    outputs.flush(
                        ctx,
                        cmd,
                        &mut seen,
                        &mut rendering,
                        &mut summary.buffer_work,
                        outputs::Cause::Observation,
                        None,
                    )?;
                    dependencies.finish(ctx, cmd, &mut rendering);
                    rendering.end(ctx, cmd, Cut::Command(Command::Observation));
                    return Ok(Some(Boundary::Report(entry_index - 1)));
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
                &mut summary.buffer_work,
                outputs::Cause::Finish,
                None,
            )?;
            dependencies.finish(ctx, cmd, &mut rendering);
            rendering.end(ctx, cmd, Cut::Finish);
            let releases = summary
                .writes
                .values()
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
            summary.reader_releases += releases.len() as u64;
            if let Some(marks) = marks {
                marks.finish(ctx, cmd);
            }
            Ok(None)
        })?;
        match boundary {
            None => break,
            Some(Boundary::Report(index)) => {
                let cut = planned
                    .next_if(|cut| cut.entry == index)
                    .ok_or(Error::Invalid(
                        "recorded observation lost its whole publication interval",
                    ))?
                    .recorded(chain.command_count());
                report_cuts.push(cut);
                continue;
            }
            Some(Boundary::Retained) => {}
        }
        let (_, product) = native.next().unwrap();
        chain.retained(&product);
        let recorded = product.recorded;
        samples.adopt(&recorded.samples)?;
        for surface in &recorded.writes {
            images.write(surface.0.handle);
        }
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
        for (sum, value) in summary.buffer_work.iter_mut().zip(recorded.buffer_work) {
            *sum += value;
        }
        summary.published_reads += recorded.published_reads;
        summary.reader_releases += recorded.reader_releases;
        rendering.finished_region();
        leases.push(product.lease);
    }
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
        compare_tables,
        dependency_work: dependencies.work,
        copy_work: summary.copy_work,
        detile_work: summary.detile_work,
        buffer_work: summary.buffer_work,
        writes: summary.writes.into_values().collect(),
        seed_images: summary.seed_images.finish(),
        has_shaders: summary.has_shaders,
        scene: summary.scene,
        window_writes: summary.window_writes,
        published_reads: summary.published_reads,
        reader_releases: summary.reader_releases,
    })
}
