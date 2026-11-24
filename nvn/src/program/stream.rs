//! The sealed command encoder is shared by ordinary and sampled commands.
use super::{
    Source, buffers, compare_batch, dependencies,
    encode::record_op,
    images::Images,
    ordered, outputs,
    probe::Marks,
    regions::{Entry, Regions},
    rendering::{Command, Cut, Cuts, Rendering},
    window_trace,
};
use crate::{
    Error,
    commands::Op,
    context::Context,
    hazards::{Hazards, Uses, access},
    surface::Surface,
};
use ash::vk;
use std::sync::Arc;
pub(super) mod commands;
mod summary;
use commands::Chain;
use summary::Summary;
mod tiling;

#[derive(Clone, Copy)]
pub(super) struct Stream<'a> {
    pub source: &'a Source,
    pub bridges: &'a [(usize, Vec<Op>)],
    pub launches: &'a [Op],
    pub gate: Option<&'a crate::predicate::Gate>,
}

pub(super) struct Recorded {
    pub samples: Arc<crate::samples::Effects>,
    pub generated: Vec<Arc<crate::generated::Run>>,
    pub generated_work: [u64; 10],
    pub generated_refusals: [u64; 9],
    pub native_work: [u64; 10],
    pub rendering_work: [u64; super::rendering::WORK],
    pub rendering_cuts: Cuts,
    pub draw_commands_removed: [u64; 6],
    pub query_work: outputs::Work,
    pub report_work: outputs::ReportWork,
    pub reports: Vec<outputs::ReportBatch>,
    pub compare_tables: Vec<crate::allocation::Span>,
    pub dependency_work: [u64; 12],
    pub copy_work: [u64; 5],
    pub detile_work: [u64; 2],
    pub buffer_work: [u64; 4],
    pub writes: Vec<Surface>,
    pub seed_images: Vec<Surface>,
    pub has_shaders: bool,
    pub scene: Vec<Arc<crate::scene::SceneOp>>,
    pub window_writes: window_trace::Writes,
    pub published_reads: u64,
    pub reader_releases: u64,
}

pub(super) fn record<'a>(
    ctx: &Context,
    streams: impl Iterator<Item = Stream<'a>> + Clone,
    cmd: vk::CommandBuffer,
    timestamps: &super::timestamps::Batches,
    marks: Option<Marks>,
    query_slots: Option<&[crate::samples::query::Query]>,
    allow_generated: bool,
) -> Result<Recorded, Error> {
    if allow_generated {
        return Err(Error::Invalid(
            "borrowed command cannot contain generated regions",
        ));
    }
    let prepared = Prepared::new(ctx, streams.clone(), false)?;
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

pub(super) fn record_owned<'a>(
    ctx: &Context,
    streams: impl Iterator<Item = Stream<'a>> + Clone,
    timestamps: &super::timestamps::Batches,
    allow_generated: bool,
) -> Result<(commands::Commands, Recorded), Error> {
    let prepared = Prepared::new(ctx, streams.clone(), allow_generated)?;
    let flags = if prepared.one_time {
        vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT
    } else if prepared.regions.selected.is_empty() {
        vk::CommandBufferUsageFlags::SIMULTANEOUS_USE
    } else {
        vk::CommandBufferUsageFlags::empty()
    };
    let mut chain = Chain::new(ctx, None, flags);
    let recorded = record_prepared(ctx, streams, &mut chain, timestamps, None, None, prepared)?;
    Ok((chain.finish(), recorded))
}

pub(super) struct Prepared<'a> {
    pub entries: Vec<Entry<'a>>,
    pub regions: Regions<'a>,
    pub one_time: bool,
}

impl<'a> Prepared<'a> {
    pub fn new(
        ctx: &Context,
        streams: impl Iterator<Item = Stream<'a>> + Clone,
        allow_generated: bool,
    ) -> Result<Self, Error> {
        let one_time = streams.clone().any(|s| s.source.metadata().has_scene);
        let entries = streams
            .enumerate()
            .flat_map(|(source, stream)| {
                stream
                    .gated_ops()
                    .map(move |(op, gate)| Entry { source, op, gate })
            })
            .collect::<Vec<_>>();
        let regions = Regions::prepare(ctx, &entries, allow_generated)?;
        Ok(Self {
            entries,
            regions,
            one_time,
        })
    }
}

fn record_prepared<'a>(
    ctx: &Context,
    streams: impl Iterator<Item = Stream<'a>> + Clone,
    chain: &mut Chain<'_>,
    timestamps: &super::timestamps::Batches,
    marks: Option<Marks>,
    query_slots: Option<&[crate::samples::query::Query]>,
    prepared: Prepared<'a>,
) -> Result<Recorded, Error> {
    let Prepared {
        entries,
        mut regions,
        ..
    } = prepared;
    let mut summary = Summary::default();
    let mut buffer_uses = Uses::default();
    for stream in streams.clone() {
        summary.collect(stream, &mut buffer_uses);
    }
    for region in regions.selected.values() {
        region.external_reads(&mut buffer_uses);
    }
    // The physical recording is one logical queue entry. Its retained fragments have
    // no intervening submission or host observation. Acquire their combined
    // external buffer inputs once, then carry exact hazards through every op.
    let mut mark_index = 0;
    let mut query_owners = Vec::new();
    // Only an ordinary unpredicated primary owns the adjacent-scope proof.
    let mut rate_reopens = regions.selected.is_empty() && marks.is_none();
    let mut at = 0;
    while at < entries.len() {
        if let Some(region) = regions.selected.get(&at) {
            at += region.len();
            continue;
        }
        rate_reopens &= entries[at].gate.is_none();
        if let Op::Launch(launch) = entries[at].op
            && let Some(owner) = &launch.samples
        {
            query_owners.push(owner.clone());
        }
        at += 1;
    }
    let mut samples = crate::samples::Recording::new(&query_owners, query_slots)?;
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
    let mut entry_index = 0;
    let mut first_segment = true;
    let mut native_work = [0; 10];
    native_work[5] = u64::from(regions.selected.is_empty());
    let entry_barriers = access::entry(&buffer_uses.finish(), &ctx.caps);
    summary.buffer_work[0] = entry_barriers.len() as u64;
    loop {
        let next_region = chain.segment(|cmd| {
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
                if let Some(region) = regions.selected.get(&entry_index) {
                    if let Some(cause) = region.before_outputs(&outputs) {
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
                    region.admit(
                        ctx,
                        cmd,
                        &mut seen,
                        &mut images,
                        &mut rendering,
                        &mut summary.published_reads,
                        &mut summary.buffer_work,
                    );
                    dependencies.record(op);
                    let index = entry_index;
                    entry_index += region.len();
                    return Ok(Some(index));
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
                    .take_while(|next| next.source == entry.source)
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
            summary.reader_releases = releases.len() as u64;
            if let Some(marks) = marks {
                marks.finish(ctx, cmd);
            }
            Ok(None)
        })?;
        let Some(index) = next_region else { break };
        let region = regions.selected.get_mut(&index).unwrap();
        let body = region.executable(ctx)?;
        chain.generated(body.command);
        native_work[usize::from(body.reused)] += 1;
        native_work[7] += u64::from(body.replaced);
        native_work[8] += u64::from(body.query.is_some());
        native_work[9] += u64::from(region.has_predicate());
        if let Some(query) = body.query {
            samples.adopt_region(query)?;
        }
        region.account(&mut rendering);
    }
    let samples = Arc::new(samples.finish()?);
    Ok(Recorded {
        samples,
        generated: regions
            .selected
            .values()
            .map(|region| region.run.clone())
            .collect(),
        generated_work: regions.work,
        generated_refusals: regions.refusals,
        native_work,
        rendering_work: rendering.work,
        rendering_cuts: rendering.cuts,
        draw_commands_removed: rendering.draw_commands_removed,
        query_work: outputs.work,
        report_work: outputs.report_work,
        reports: outputs.reports,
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

impl<'a> Stream<'a> {
    pub fn ops(self) -> impl Iterator<Item = &'a Op> {
        self.gated_ops().map(|(op, _)| op)
    }

    pub fn gated_ops(self) -> impl Iterator<Item = (&'a Op, Option<&'a crate::predicate::Gate>)> {
        ordered::interleaved(self.source, self.bridges, self.launches)
            .map(move |(op, original)| (op, if original { self.gate } else { None }))
    }
}
