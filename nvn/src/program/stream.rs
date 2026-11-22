//! The sealed command encoder is shared by ordinary and sampled commands.
use super::{
    Source, buffers, dependencies,
    encode::record_op,
    images::Images,
    ordered, outputs,
    probe::Marks,
    regions::{Entry, Regions},
    rendering::{Cut, Rendering},
    window_trace,
};
use crate::{
    Error,
    commands::Op,
    context::Context,
    hazards::{Hazards, Uses, access},
    surface::{Surface, Transfer},
};
use ash::vk;
use std::{collections::HashMap, sync::Arc};
mod tiling;

#[derive(Clone, Copy)]
pub(super) struct Stream<'a> {
    pub source: &'a Source,
    pub bridges: &'a [(usize, Vec<Op>)],
    pub launches: &'a [Op],
    pub gate: Option<&'a crate::predicate::Gate>,
}

pub(super) struct Recorded {
    pub samples: crate::samples::Effects,
    pub generated: Vec<Arc<crate::generated::Run>>,
    pub generated_work: [u64; 10],
    pub generated_refusals: [u64; 7],
    pub native_work: [u64; 8],
    pub rendering_work: [u64; 9],
    pub rendering_cuts: [u64; 7],
    pub draw_commands_removed: [u64; 6],
    pub query_work: [u64; 5],
    pub report_work: [u64; 7],
    pub reports: Vec<outputs::ReportBatch>,
    pub dependency_work: [u64; 12],
    pub copy_work: [u64; 5],
    pub detile_work: [u64; 2],
    pub buffer_work: [u64; 4],
    pub writes: Vec<Surface>,
    pub has_shaders: bool,
    pub scene: Vec<Arc<crate::scene::SceneOp>>,
    pub window_writes: window_trace::Writes,
    pub published_reads: u64,
    pub reader_releases: u64,
}

#[derive(Default)]
struct Summary {
    query_owners: Vec<crate::Samples>,
    copy_work: [u64; 5],
    detile_work: [u64; 2],
    buffer_work: [u64; 4],
    writes: HashMap<vk::Image, Surface>,
    published_reads: u64,
    reader_releases: u64,
    has_shaders: bool,
    scene: Vec<Arc<crate::scene::SceneOp>>,
    window_writes: window_trace::Writes,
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
    let prepared = Prepared::new(ctx, streams.clone(), allow_generated && marks.is_none())?;
    record_prepared(ctx, streams, cmd, timestamps, marks, query_slots, prepared)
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
                stream.ops().map(move |op| Entry {
                    source,
                    op,
                    gate: stream.gate,
                })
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

pub(super) fn record_prepared<'a>(
    ctx: &Context,
    streams: impl Iterator<Item = Stream<'a>> + Clone,
    cmd: vk::CommandBuffer,
    timestamps: &super::timestamps::Batches,
    marks: Option<Marks>,
    query_slots: Option<&[crate::samples::query::Query]>,
    prepared: Prepared<'a>,
) -> Result<Recorded, Error> {
    let Prepared {
        entries,
        regions,
        one_time,
    } = prepared;
    let one_time = one_time || marks.is_some();
    unsafe {
        ctx.vk.begin_command_buffer(
            cmd,
            &vk::CommandBufferBeginInfo::default().flags(if one_time {
                vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT
            } else if regions.selected.is_empty() {
                vk::CommandBufferUsageFlags::SIMULTANEOUS_USE
            } else {
                // DGC permits sequential reuse after physical retirement, but
                // forbids simultaneous execution of this command buffer.
                vk::CommandBufferUsageFlags::empty()
            }),
        )?;
    }
    if let Some(marks) = marks {
        marks.begin(ctx, cmd);
    }
    let mut summary = Summary::default();
    let mut buffer_uses = Uses::default();
    for stream in streams.clone() {
        summary.collect(stream, &mut buffer_uses);
    }
    // The physical recording is one queue entry. Its retained fragments have
    // no intervening submission or host observation. Acquire their combined
    // external buffer inputs once, then carry exact hazards through every op.
    let entry = access::entry(&buffer_uses.finish(), &ctx.caps);
    summary.buffer_work[0] = entry.len() as u64;
    if !entry.is_empty() {
        unsafe {
            ctx.vk.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().buffer_memory_barriers(&entry),
            );
        }
    }
    let mut mark_index = 0;
    let mut samples = crate::samples::Recording::new(&summary.query_owners, query_slots)?;
    let mut outputs = outputs::Pending::default();
    let mut dependencies = dependencies::Pending::default();
    let mut seen = Hazards::default();
    let mut images = Images::default();
    let mut rendering = Rendering::default();
    // Query resets must be outside rendering. Each source occurrence owns
    // disjoint query slots, so all resets precede the first operation safely.
    timestamps.begin(cmd);
    samples.reset(cmd);
    let mut entry_index = 0;
    while entry_index < entries.len() {
        let entry = entries[entry_index];
        let op = entry.op;
        let timestamps = timestamps.for_source(entry.source);
        if let Some(region) = regions.selected.get(&entry_index) {
            if region.before_outputs(&outputs) {
                outputs.flush(
                    ctx,
                    cmd,
                    &mut seen,
                    &mut rendering,
                    &mut summary.buffer_work,
                )?;
            }
            dependencies.before(op, ctx, cmd, &mut rendering);
            region.record(
                ctx,
                cmd,
                &mut seen,
                &mut images,
                &mut rendering,
                &mut summary.published_reads,
                &mut summary.buffer_work,
                &mut samples,
            )?;
            dependencies.record(op);
            entry_index += region.len();
            continue;
        }
        entry_index += 1;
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
            if outputs.before(op) {
                outputs.flush(
                    ctx,
                    cmd,
                    &mut seen,
                    &mut rendering,
                    &mut summary.buffer_work,
                )?;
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
                rendering.end(ctx, cmd, Cut::Command);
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
    let samples = samples.finish()?;
    unsafe { ctx.vk.end_command_buffer(cmd) }?;
    Ok(Recorded {
        samples,
        generated: regions
            .selected
            .values()
            .map(|region| region.run.clone())
            .collect(),
        generated_work: regions.work,
        generated_refusals: regions.refusals,
        native_work: [0; 8],
        rendering_work: rendering.work,
        rendering_cuts: rendering.cuts,
        draw_commands_removed: rendering.draw_commands_removed,
        query_work: outputs.work,
        report_work: outputs.report_work,
        reports: outputs.reports,
        dependency_work: dependencies.work,
        copy_work: summary.copy_work,
        detile_work: summary.detile_work,
        buffer_work: summary.buffer_work,
        writes: summary.writes.into_values().collect(),
        has_shaders: summary.has_shaders,
        scene: summary.scene,
        window_writes: summary.window_writes,
        published_reads: summary.published_reads,
        reader_releases: summary.reader_releases,
    })
}

impl<'a> Stream<'a> {
    pub fn ops(self) -> impl Iterator<Item = &'a Op> {
        ordered::interleaved(self.source, self.bridges, self.launches)
    }
}

impl Summary {
    fn collect(&mut self, stream: Stream<'_>, buffer_uses: &mut Uses) {
        let Self { writes, .. } = self;
        let source = stream.source;
        if let Some(gate) = stream.gate {
            let use_ = gate.read();
            buffer_uses.add(&use_.span, use_.scope);
        }
        for (seq, op) in stream.ops().enumerate() {
            if let Some(extent) = source.window_extent {
                self.window_writes.record(extent, seq, op);
            }
            buffers::visit(op, |span, scope| buffer_uses.add(span, scope));
            match op {
                Op::Timestamp(_) | Op::SampleReport(..) => {}
                Op::Scene(scene) => {
                    scene.images(|s, _, write| {
                        if write {
                            writes.entry(s.0.handle).or_insert_with(|| s.clone());
                        }
                    });
                    self.scene.push(scene.clone());
                }
                Op::TileTransfer(t) => {
                    let s = t.image();
                    if t.to_image() {
                        writes.entry(s.0.handle).or_insert_with(|| s.clone());
                    }
                }
                Op::ReadBlocks(_) => {}
                Op::Astc(d) => {
                    writes
                        .entry(d.image().0.handle)
                        .or_insert_with(|| d.image().clone());
                }
                Op::CopyImage(c) => {
                    writes
                        .entry(c.dst.0.handle)
                        .or_insert_with(|| c.dst.clone());
                }
                Op::Regions(r) => {
                    if !r.read {
                        writes
                            .entry(r.image.0.handle)
                            .or_insert_with(|| r.image.clone());
                    }
                }
                Op::Clear(c) => {
                    let s = c.view.surface();
                    writes.entry(s.0.handle).or_insert_with(|| s.clone());
                }
                Op::ClearTexture(c) => {
                    let s = &c.surface;
                    writes.entry(s.0.handle).or_insert_with(|| s.clone());
                }
                Op::Launch(l) => {
                    if let Some(owner) = &l.samples {
                        self.query_owners.push(owner.clone());
                    }
                    l.physical_image_writes(|s| {
                        writes.entry(s.0.handle).or_insert_with(|| s.clone());
                    });
                    self.has_shaders = true;
                }
                Op::Copy { origin, .. } => self.copy_work[*origin as usize] += 1,
                Op::Compare(_)
                | Op::EventSignal(_)
                | Op::Fill { .. }
                | Op::HostRead(_)
                | Op::HostRaw(_) => {}
                Op::InitializeImage(image) => {
                    writes
                        .entry(image.0.handle)
                        .or_insert_with(|| image.clone());
                }
                Op::UploadImage(up) => {
                    writes
                        .entry(up.target.0.handle)
                        .or_insert_with(|| up.target.clone());
                }
                Op::Image(copy) => {
                    if copy.transfer != Transfer::Read {
                        writes
                            .entry(copy.surface.0.handle)
                            .or_insert_with(|| copy.surface.clone());
                    }
                }
                Op::Barrier(_) | Op::SampleBoundary(..) | Op::SampleReduce(_) => {}
            }
        }
    }
}
