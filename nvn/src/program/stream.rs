//! The sealed command encoder is shared by ordinary and sampled commands.
use super::{Source, images::Images, ordered, outputs, rendering::Cuts, tapes};
use crate::{
    Error, commands::Op, context::Context, hazards::Hazards, predicate::Gate, surface::Surface,
};
use std::sync::Arc;
pub(super) mod commands;
mod recording;
pub(super) use recording::{record_owned, with_tail_host_raw_release};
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

/// Strictly prove per-entry occlusion query requirements in a single O(N) reverse pass:
/// - `Skip` when a counter is unconditionally reset before any report.
/// - `Binary` when a report's 8-byte count is consumed ONLY by `== 0`/`!= 0`
///   `Op::Compare`, the counter is reset after the report, and the destination
///   is overwritten before stream exit with no host/unknown readers.
/// - `Precise` for all exact-count or unknown/external consumers.
pub(in crate::program) fn sample_policies(entries: &[Entry<'_>]) -> Vec<SamplePolicy> {
    #[derive(Clone, Copy)]
    enum DstUse {
        /// Overwritten before any reader; no binary compare seen yet.
        Overwritten,
        /// Consumed ONLY by `== 0`/`!= 0` `Op::Compare` and overwritten before exit.
        BinaryThenOverwritten,
    }

    let has_samples = entries
        .iter()
        .any(|e| matches!(e.op, Op::Launch(l) if l.samples.is_some()));
    if !has_samples {
        return Vec::new();
    }
    let mut policies = vec![SamplePolicy::Precise; entries.len()];
    let mut counter_state = platform::fast_hash::FastHashMap::<usize, SamplePolicy>::default();
    let mut dst_state = platform::fast_hash::FastHashMap::<u64, DstUse>::default();
    let mut min_addr = u64::MAX;
    let mut max_end = 0u64;

    let record_overwrite =
        |addr: u64,
         dst_state: &mut platform::fast_hash::FastHashMap<u64, DstUse>,
         min_addr: &mut u64,
         max_end: &mut u64| {
            dst_state.insert(addr, DstUse::Overwritten);
            *min_addr = (*min_addr).min(addr);
            *max_end = (*max_end).max(addr.saturating_add(8));
        };

    let invalidate_span =
        |lo: u64,
         hi: u64,
         dst_state: &mut platform::fast_hash::FastHashMap<u64, DstUse>,
         min_addr: u64,
         max_end: u64| {
            if dst_state.is_empty() || hi <= min_addr || lo >= max_end {
                return;
            }
            dst_state.retain(|&addr, _| hi <= addr || lo >= addr.saturating_add(8));
        };

    for i in (0..entries.len()).rev() {
        let entry = entries[i];
        if entry.report_cut {
            dst_state.clear();
            min_addr = u64::MAX;
            max_end = 0;
        }
        match entry.op {
            Op::SampleBoundary(owner, crate::samples::Boundary::Reset) => {
                counter_state.insert(owner.identity(), SamplePolicy::Skip);
            }
            Op::SampleReduce(queries) => {
                if let Some(q) = queries.first() {
                    counter_state.insert(q.owner().identity(), SamplePolicy::Precise);
                }
            }
            Op::SampleReport(owner, report) => {
                let id = owner.identity();
                let addr = report.dst.buffer.address + report.dst.offset;
                let counter_reset_after =
                    matches!(counter_state.get(&id), Some(SamplePolicy::Skip));
                let policy = if counter_reset_after
                    && !entry.report_cut
                    && matches!(dst_state.get(&addr), Some(DstUse::BinaryThenOverwritten))
                {
                    SamplePolicy::Binary
                } else {
                    SamplePolicy::Precise
                };
                counter_state.insert(id, policy);
                // Overwrites [addr, addr + 16); invalidate any partial overlap then mark count overwritten.
                invalidate_span(
                    addr,
                    addr.saturating_add(report.dst.len),
                    &mut dst_state,
                    min_addr,
                    max_end,
                );
                if entry.gate.is_none() && report.dst.len >= 8 {
                    record_overwrite(addr, &mut dst_state, &mut min_addr, &mut max_end);
                }
            }
            Op::Timestamp(report) => {
                let addr = report.dst.buffer.address + report.dst.offset;
                invalidate_span(
                    addr,
                    addr.saturating_add(report.dst.len),
                    &mut dst_state,
                    min_addr,
                    max_end,
                );
                if entry.gate.is_none() && report.dst.len >= 8 {
                    record_overwrite(addr, &mut dst_state, &mut min_addr, &mut max_end);
                }
            }
            Op::Compare(cmp) => {
                if !dst_state.is_empty() {
                    let res = cmp.result();
                    let res_lo = res.buffer.address + res.offset;
                    invalidate_span(
                        res_lo,
                        res_lo.saturating_add(res.len),
                        &mut dst_state,
                        min_addr,
                        max_end,
                    );
                    let [mask, first, second, _] = *cmp.operands();
                    for span in cmp.reads() {
                        let lo = span.buffer.address + span.offset;
                        let hi = lo.saturating_add(span.len);
                        if hi <= min_addr || lo >= max_end {
                            continue;
                        }
                        let is_zero_pred = span.len == 8
                            && (((mask & 3) == 1 && first == lo && second == 0)
                                || ((mask & 3) == 2 && second == lo && first == 0));
                        if is_zero_pred {
                            if let Some(st @ DstUse::Overwritten) = dst_state.get_mut(&lo) {
                                *st = DstUse::BinaryThenOverwritten;
                            }
                            // Invalidate any other tracked key that partially overlaps [lo, hi).
                            dst_state.retain(|&addr, _| {
                                addr == lo || hi <= addr || lo >= addr.saturating_add(8)
                            });
                        } else {
                            invalidate_span(lo, hi, &mut dst_state, min_addr, max_end);
                        }
                    }
                }
            }
            Op::Launch(launch) => {
                if let Some(owner) = &launch.samples {
                    policies[i] = counter_state
                        .get(&owner.identity())
                        .copied()
                        .unwrap_or(SamplePolicy::Precise);
                } else {
                    policies[i] = SamplePolicy::Skip;
                }
                if !dst_state.is_empty() {
                    if launch.shader_storage_writes() {
                        dst_state.clear();
                        min_addr = u64::MAX;
                        max_end = 0;
                    } else {
                        launch.visit_buffer_uses(|u| {
                            let lo = u.span.buffer.address + u.span.offset;
                            invalidate_span(
                                lo,
                                lo.saturating_add(u.span.len),
                                &mut dst_state,
                                min_addr,
                                max_end,
                            );
                        });
                    }
                }
            }
            Op::Fill { dst, .. } => {
                let lo = dst.buffer.address + dst.offset;
                let hi = lo.saturating_add(dst.len);
                if !dst_state.is_empty() && hi > min_addr && lo < max_end {
                    if entry.gate.is_none() {
                        dst_state.retain(|&addr, st| {
                            if addr >= lo && addr.saturating_add(8) <= hi {
                                *st = DstUse::Overwritten;
                                true
                            } else {
                                hi <= addr || lo >= addr.saturating_add(8)
                            }
                        });
                    } else {
                        invalidate_span(lo, hi, &mut dst_state, min_addr, max_end);
                    }
                }
            }
            Op::Copy { src, dst, .. } => {
                if !dst_state.is_empty() {
                    let s_lo = src.buffer.address + src.offset;
                    let s_hi = s_lo.saturating_add(src.len);
                    let d_lo = dst.buffer.address + dst.offset;
                    let d_hi = d_lo.saturating_add(dst.len);
                    if entry.gate.is_none() && d_hi > min_addr && d_lo < max_end {
                        dst_state.retain(|&addr, st| {
                            if addr >= d_lo && addr.saturating_add(8) <= d_hi {
                                *st = DstUse::Overwritten;
                                true
                            } else {
                                d_hi <= addr || d_lo >= addr.saturating_add(8)
                            }
                        });
                    } else {
                        invalidate_span(d_lo, d_hi, &mut dst_state, min_addr, max_end);
                    }
                    invalidate_span(s_lo, s_hi, &mut dst_state, min_addr, max_end);
                }
            }
            Op::HostRead(_) | Op::HostRaw(_) | Op::EventSignal(_) | Op::Scene(_) => {
                dst_state.clear();
                min_addr = u64::MAX;
                max_end = 0;
            }
            other => {
                if !dst_state.is_empty() {
                    super::buffers::visit(other, |span, _| {
                        let lo = span.buffer.address + span.offset;
                        invalidate_span(
                            lo,
                            lo.saturating_add(span.len),
                            &mut dst_state,
                            min_addr,
                            max_end,
                        );
                    });
                }
            }
        }
        if !dst_state.is_empty()
            && let Some(read) = entry.gate.and_then(|gate| gate.read_for(entry.op))
        {
            let lo = read.span.buffer.address + read.span.offset;
            invalidate_span(
                lo,
                lo.saturating_add(read.span.len),
                &mut dst_state,
                min_addr,
                max_end,
            );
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
    pub report_cuts: Vec<super::observation::ReportCut>,
    pub dependency_work: [u64; 12],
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
        // Pure native draw islands now record as reusable secondary CBs with
        // zero primary-CB split and zero DGC PFP_SYNC_ME, so 4+ draws pay off.
        const MIN_RETAINED_ISLAND_DRAWS: usize = 4;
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
