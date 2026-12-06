//! The sealed command encoder is shared by ordinary and sampled commands.
use super::{Source, images::Images, ordered, outputs, rendering::Cuts, tapes};
use crate::{
    Error, commands::Op, context::Context, hazards::Hazards, predicate::Gate, surface::Surface,
};
use std::sync::Arc;
pub(in crate::program) mod commands;
mod recording;
pub(super) use recording::{EntryBarrierMode, record_owned, with_ordered_encoding};
mod tiling {
    //! Pack a consecutive run without crossing a pending report consumer.
    use super::{Hazards, Images, Op, outputs};
    use crate::{
        hazards::Scope,
        tiling::{DetileRun, DetileWork},
    };
    use ash::vk;
    use std::iter::Peekable;

    pub(super) fn select<'a>(
        first: &'a Op,
        remaining: &mut Peekable<impl Iterator<Item = &'a Op>>,
        outputs: &outputs::Pending,
    ) -> Option<DetileRun<'a>> {
        let Op::TileTransfer(first) = first else {
            return None;
        };
        let next = *remaining.peek()?;
        let Op::TileTransfer(second) = next else {
            return None;
        };
        if outputs.before(next, None).is_some() {
            return None;
        }
        let mut run = DetileRun::start(first, second)?;
        remaining.next();
        while let Some(&next @ Op::TileTransfer(transfer)) = remaining.peek() {
            if outputs.before(next, None).is_some() || !run.push(transfer) {
                break;
            }
            remaining.next();
        }
        Some(run)
    }

    pub(super) fn record(
        run: DetileRun<'_>,
        cmd: vk::CommandBuffer,
        seen: &mut Hazards,
        images: &mut Images,
        work: &mut DetileWork,
    ) {
        // The grouped acquire publishes precisely these raw ranges at COMPUTE.
        // Each is read-only, so overlapping raw inputs cannot depend on each other.
        run.record(cmd, work);
        let scope = Scope::new(
            vk::PipelineStageFlags2::COMPUTE_SHADER,
            vk::AccessFlags2::SHADER_STORAGE_READ,
            false,
        );
        for (transfer, reads_raw) in run.transfers() {
            debug_assert!(transfer.to_image());
            if reads_raw {
                transfer.visit_raw(|span| seen.acquired_read(span, scope));
            }
            images.write_with(
                transfer.image(),
                vk::PipelineStageFlags2::COMPUTE_SHADER,
                vk::AccessFlags2::SHADER_STORAGE_WRITE,
            );
        }
    }
}
#[derive(Clone, Copy)]
pub(super) struct Entry<'a> {
    pub source: usize,
    pub op: &'a Op,
    pub gate: Option<&'a crate::predicate::Gate>,
    pub report_cut: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::program) enum SamplePolicy {
    /// No counter, or counter is strictly reset before any report in this stream.
    Skip,
    /// Strictly proven binary (== 0 / != 0) predicate-only consumer -> omit PRECISE.
    Binary,
    /// Exact count or unknown/external consumer -> retain PRECISE.
    Precise,
}

/// Single O(N) reverse pass proving when an occlusion-query counter is
/// unconditionally reset before any report in this stream (`Skip`).
pub(in crate::program) fn sample_policies(entries: &[Entry<'_>]) -> Vec<SamplePolicy> {
    let has_samples = entries
        .iter()
        .any(|e| matches!(e.op, Op::Launch(l) if l.samples.is_some()));
    if !has_samples {
        return Vec::new();
    }
    let mut policies = vec![SamplePolicy::Skip; entries.len()];
    // Typically 1-2 counter owners exist per stream; keep an inline list to avoid HashMap overhead.
    let mut skip_inline = [0usize; 8];
    let mut skip_len = 0usize;
    let mut skip_overflow: Vec<usize> = Vec::new();
    let contains_skip = |id: usize, inline: &[usize; 8], len: usize, overflow: &[usize]| {
        inline[..len].contains(&id) || overflow.contains(&id)
    };
    let insert_skip =
        |id: usize, inline: &mut [usize; 8], len: &mut usize, overflow: &mut Vec<usize>| {
            if inline[..*len].contains(&id) || overflow.contains(&id) {
                return;
            }
            if *len < inline.len() {
                inline[*len] = id;
                *len += 1;
            } else {
                overflow.push(id);
            }
        };
    let remove_skip =
        |id: usize, inline: &mut [usize; 8], len: &mut usize, overflow: &mut Vec<usize>| {
            if let Some(pos) = inline[..*len].iter().position(|&x| x == id) {
                *len -= 1;
                inline[pos] = inline[*len];
            } else if let Some(pos) = overflow.iter().position(|&x| x == id) {
                overflow.swap_remove(pos);
            }
        };
    for i in (0..entries.len()).rev() {
        match entries[i].op {
            Op::SampleBoundary(owner, crate::samples::Boundary::Reset) => {
                insert_skip(
                    owner.identity(),
                    &mut skip_inline,
                    &mut skip_len,
                    &mut skip_overflow,
                );
            }
            Op::SampleReport(owner, _) => {
                remove_skip(
                    owner.identity(),
                    &mut skip_inline,
                    &mut skip_len,
                    &mut skip_overflow,
                );
            }
            Op::SampleReduce(queries) => {
                if let Some(q) = queries.first() {
                    remove_skip(
                        q.owner().identity(),
                        &mut skip_inline,
                        &mut skip_len,
                        &mut skip_overflow,
                    );
                }
            }
            Op::Launch(launch) => {
                if let Some(owner) = &launch.samples {
                    policies[i] = if contains_skip(
                        owner.identity(),
                        &skip_inline,
                        skip_len,
                        &skip_overflow,
                    ) {
                        SamplePolicy::Skip
                    } else {
                        SamplePolicy::Precise
                    };
                }
            }
            _ => {}
        }
    }
    policies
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
    pub pass_timing: Option<Arc<super::pass_timing::PassTimings>>,
    pub execution_bytes: Vec<super::execution_bytes::Capture>,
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
    pub deferred_outputs: Option<outputs::Deferred>,
    pub report_cuts: Vec<super::observation::ReportCut>,
    pub dependency_work: [u64; 12],
    pub sample_policy_work: [u64; 3],
    pub op_work: [u64; 7],
    pub copy_work: [u64; 5],
    pub detile_work: crate::tiling::DetileWork,
    pub depth_route_ids: Box<[u64]>,
    pub buffer_work: [u64; 4],
    pub writes: Vec<Surface>,
    pub seed_images: Vec<Surface>,
    pub has_shaders: bool,
    pub scene: Vec<Arc<crate::scene::SceneOp>>,
    pub published_reads: u64,
    pub reader_releases: u64,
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
        // Pure native draw islands record as reusable secondary CBs with zero
        // primary-CB split and zero DGC PFP_SYNC_ME; require 8+ draws so tiny
        // islands do not add two extra render-pass cuts inside a large pass.
        const MIN_RETAINED_ISLAND_DRAWS: usize = 8;
        let mut at = 0;
        while at < self.entries.len() {
            let pairable = |entry: &Entry<'_>| {
                !entry.report_cut
                    && matches!(entry.op, Op::Launch(launch) if launch.draw().is_some()
                        && launch.readonly_storage())
            };
            if pairable(&self.entries[at]) {
                let run = self.entries[at..]
                    .iter()
                    .take(MIN_RETAINED_ISLAND_DRAWS)
                    .take_while(|entry| pairable(entry))
                    .count();
                if run < MIN_RETAINED_ISLAND_DRAWS {
                    self.declined[8] += run as u64;
                    at += run;
                    continue;
                }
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
            if count < MIN_RETAINED_ISLAND_DRAWS {
                // Too few consecutive native-eligible draws to justify a
                // primary-CB split; keep this small island inline.
                self.declined[8] += count as u64;
                at += count;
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
                                Some((_, crate::predicate::Binding::Skip)) => (None, None),
                                Some((range, binding)) => {
                                    main.gate = binding.gate();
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
