//! The sealed command encoder is shared by ordinary and sampled commands.
use super::{
    Source, buffers, compare_batch, dependencies,
    encode::record_op,
    images::Images,
    ordered, outputs,
    probe::Marks,
    rendering::{Command, Cut, Cuts, Rendering},
    tapes, window_trace,
};
use crate::{
    Error,
    commands::Op,
    context::Context,
    hazards::{BufferScope, Hazards},
    predicate::{Gate, OpGate},
    surface::Surface,
};
use ash::vk;
use std::sync::Arc;
pub(super) mod commands;
use commands::Chain;
mod recording;
mod tiling;
use recording::record_prepared;

#[derive(Clone, Copy)]
pub(super) struct Entry<'a> {
    pub source: usize,
    pub op: &'a Op,
    pub gate: Option<&'a crate::predicate::Gate>,
    pub report_cut: bool,
}

#[derive(Clone, Copy)]
pub(super) struct Positioned<'a> {
    pub op: &'a Op,
    pub original: Option<usize>,
    pub gate: Option<&'a Gate>,
}

impl<'a> Positioned<'a> {
    fn unmasked(op: &'a Op) -> Self {
        Self {
            op,
            original: None,
            gate: None,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Stream<'a> {
    pub source: &'a Source,
    pub bridges: &'a [(usize, Vec<Op>)],
    pub launches: &'a [Op],
    pub gate: &'a crate::predicate::Gates,
    pub report_cuts: &'a [super::observation::ReportSelection],
}

pub(super) struct Recorded {
    pub samples: Arc<crate::samples::Effects>,
    pub tapes: Vec<tapes::Lease>,
    pub generated_work: [u64; 10],
    pub generated_refusals: [u64; 9],
    pub native_work: [u64; 10],
    pub rendering_work: [u64; super::rendering::WORK],
    pub rendering_cuts: Cuts,
    pub draw_commands_removed: [u64; 6],
    pub query_work: outputs::Work,
    pub report_work: outputs::ReportWork,
    pub reports: Vec<outputs::ReportBatch>,
    pub report_cuts: Vec<super::observation::ReportCut>,
    pub dependency_work: [u64; 12],
    pub copy_work: [u64; 5],
    pub detile_work: [u64; 2],
    pub depth_route_ids: Box<[u64]>,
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

pub(super) fn record_owned<'a>(
    ctx: &Arc<Context>,
    streams: impl Iterator<Item = Stream<'a>> + Clone,
    mut prepared: Prepared<'a>,
    timestamps: &super::timestamps::Batches,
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

pub(super) struct Prepared<'a> {
    pub entries: Vec<Entry<'a>>,
    pub native: Vec<(std::ops::Range<usize>, tapes::Product)>,
    pub one_time: bool,
    pub report_cuts: Vec<super::observation::PlannedReport>,
    pub declined: [u64; 10],
    pub refusals: [u64; 9],
}

impl<'a> Prepared<'a> {
    pub fn new(streams: impl Iterator<Item = Stream<'a>> + Clone, allow_report_cuts: bool) -> Self {
        let one_time = streams.clone().any(|s| s.source.metadata().has_scene);
        let (mut entries, mut report_cuts) = super::observation::report_entries(streams);
        super::observation::qualify_report_cuts(&mut entries, &mut report_cuts, allow_report_cuts);
        Self {
            entries,
            native: Vec::new(),
            one_time,
            report_cuts,
            declined: [0; 10],
            refusals: [0; 9],
        }
    }

    fn retain(
        &mut self,
        ctx: &Arc<Context>,
        cache: &Arc<tapes::Cache>,
        tape_work: &mut [u64; tapes::WORK],
    ) -> Result<(), Error> {
        let mut at = 0;
        while at < self.entries.len() {
            let pairable = |entry: &Entry<'_>| {
                !entry.report_cut
                    && matches!(entry.op, Op::Launch(launch) if launch.draw().is_some()
                        && launch.readonly_storage())
            };
            // An isolated draw inside a mixed stream cannot share a native
            // draw body. Keep it on the surrounding recorder: otherwise one
            // original draw creates its own tape, command-chain break, and
            // potentially a separate generated-command preprocess primary.
            // The whole-programme tape path has already had first refusal.
            if pairable(&self.entries[at])
                && self.entries.get(at + 1).is_none_or(|next| !pairable(next))
            {
                self.declined[8] += 1;
                at += 1;
                continue;
            }
            let count = tapes::draw_count(ctx, &self.entries[at..]);
            if count == 0 {
                if let Op::Launch(launch) = self.entries[at].op
                    && launch.draw().is_some()
                {
                    self.declined[0] += 1;
                    self.declined[4] += 1;
                    if let Some(reason) = launch.generated_decline() {
                        let index = match reason {
                            "unsupported_args" => 0,
                            "dynamic_stride" => 1,
                            "vertex_bounds" => 2,
                            "index_bounds" => 3,
                            "duplicate_binding" => 4,
                            "resident_heap" => 5,
                            "push_bounds" => 6,
                            "primitive_restart" => 7,
                            "sparse_vertex_binding" => 8,
                            _ => unreachable!("generated eligibility reason"),
                        };
                        self.refusals[index] += 1;
                    }
                }
                at += 1;
                continue;
            }
            if count == 1 {
                // The next draw could share a tape structurally, but lacked
                // native admission. Keep this isolated draw inline as well.
                self.declined[8] += 1;
                at += 1;
                continue;
            }
            let entries = &self.entries[at..at + count];
            let mut work = [0; tapes::WORK];
            let product = ctx.allocate_required("tape", || {
                work.fill(0);
                cache.prepare_draws(ctx, entries, &mut work)
            })?;
            for (index, value) in work.into_iter().enumerate() {
                if (29..32).contains(&index) || index == 39 {
                    tape_work[index] = tape_work[index].max(value);
                } else {
                    tape_work[index] += value;
                }
            }
            if let Some(product) = product {
                self.native.push((at..at + count, product));
            } else {
                self.declined[0] += count as u64;
                self.declined[4] += count as u64;
            }
            at += count;
        }
        Ok(())
    }
}

impl<'a> Stream<'a> {
    pub fn predicate_reads(self) -> impl Iterator<Item = &'a crate::PhysicalSlice> {
        self.gate.reads()
    }

    pub fn positioned(self) -> impl Iterator<Item = Positioned<'a>> {
        // The comparison precedes even the first unconditional body bridge.
        // It observes no body gate or source-relative report selection.
        let whole = self.gate.whole_gate();
        let mut rows = self.gate.operations().iter().peekable();
        self.gate
            .whole_prelude()
            .into_iter()
            .map(Positioned::unmasked)
            .chain(
                ordered::interleaved_positions(self.source, self.bridges, self.launches).flat_map(
                    move |(op, original, index)| {
                        let (prelude, main) = if !original {
                            (None, Some(Positioned::unmasked(op)))
                        } else {
                            // The same ordered cursor provides the skip, prelude
                            // and draw verdict. Bridges never advance it.
                            while rows.next_if(|(range, _)| range.end <= index).is_some() {}
                            let mut main = Positioned {
                                op,
                                original: Some(index),
                                gate: whole,
                            };
                            match rows.peek().filter(|(range, _)| range.contains(&index)) {
                                Some((_, OpGate::Skip)) => (None, None),
                                Some((range, OpGate::Predicate(binding))) => {
                                    main.gate = Some(binding.gate());
                                    let prelude = (range.start == index)
                                        .then(|| binding.prelude())
                                        .flatten()
                                        .map(Positioned::unmasked);
                                    (prelude, Some(main))
                                }
                                None => (None, Some(main)),
                            }
                        };
                        prelude.into_iter().chain(main)
                    },
                ),
            )
    }

    pub fn ops(self) -> impl Iterator<Item = &'a Op> {
        self.positioned().map(|entry| entry.op)
    }
}
