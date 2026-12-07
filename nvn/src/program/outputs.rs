//! Query samples stay at their source positions. Their private resolve/copy
//! implementations execute before the first overlapping buffer consumer, alias
//! or opaque effect, or physical completion. Disjoint buffer transfers and known
//! dependency domains do not observe them. An exact host point acquires only
//! its demanded bytes. No unresolved output escapes the final recording tail.
mod batch;
mod capture;
pub(super) mod cohort;
pub(super) mod copies;
mod cut {
    //! First physical consumer of deferred report bytes. Count only cuts which
    //! actually close rendering; general operation tracing is not needed.
    use crate::{allocation::Span, commands::Op, hazards::Ranges};
    use ash::vk;

    #[derive(Clone, Copy)]
    pub(in crate::program) enum Cause {
        Compare,
        Gate,
        Draw,
        Dispatch,
        Transfer,
        AliasOrOpaque,
        Observation,
        Barrier,
        Finish,
    }

    pub(in crate::program) const FUSED_COMPARE: usize = 5 + Cause::Finish as usize + 1;
    pub(in crate::program) const WORK: usize = FUSED_COMPARE + 1;
    pub(in crate::program) type Work = [u64; WORK];

    pub(in crate::program) fn flush(work: &mut Work, cause: Cause, rendering: bool) {
        work[3] += 1;
        if rendering {
            work[5 + cause as usize] += 1;
        }
    }

    /// Same physical buffer and exact range, including aliases to the same
    /// allocation. Image representation transitions retain their own ordered cut.
    pub(in crate::program) struct Writes {
        entries: smallvec::SmallVec<[(vk::Buffer, Ranges); 4]>,
        guest_buckets: [u64; 4],
        guest_min: u64,
        guest_max: u64,
    }

    impl Default for Writes {
        fn default() -> Self {
            Self {
                entries: smallvec::SmallVec::new(),
                guest_buckets: [0; 4],
                guest_min: u64::MAX,
                guest_max: 0,
            }
        }
    }

    impl Writes {
        pub fn record(&mut self, op: &Op) {
            super::buffers::visit(op, |span, scope| {
                if scope.write && span.len != 0 {
                    let start = span.offset;
                    let end = start + span.len;
                    if let Some((_, ranges)) = self
                        .entries
                        .iter_mut()
                        .find(|(buf, _)| *buf == span.buffer.handle)
                    {
                        ranges.insert(start, end);
                    } else {
                        let mut ranges = Ranges::default();
                        ranges.insert(start, end);
                        self.entries.push((span.buffer.handle, ranges));
                    }
                    if span.buffer.guest_origin.get().is_some() {
                        let addr = span.buffer.address + start;
                        let addr_end = addr + span.len;
                        self.guest_min = self.guest_min.min(addr);
                        self.guest_max = self.guest_max.max(addr_end);
                        self.guest_buckets = crate::physical::inputs::buckets_or(
                            self.guest_buckets,
                            crate::physical::inputs::range_buckets(addr, addr_end),
                        );
                    }
                }
            });
        }

        #[inline]
        pub fn overlaps(&self, span: &Span) -> bool {
            let handle = span.buffer.handle;
            for (buf, ranges) in &self.entries {
                if *buf == handle {
                    return ranges.overlaps(span.offset, span.offset + span.len);
                }
            }
            false
        }

        #[inline]
        pub fn may_overlap_guest_summary(&self, summary: crate::execute::GuestSummary) -> bool {
            if !summary.known_complete || summary.has_non_guest {
                return true;
            }
            if !summary.any_access || self.guest_min >= self.guest_max {
                return false;
            }
            if summary.has_envelope
                && (summary.max_addr <= self.guest_min || self.guest_max <= summary.min_addr)
            {
                return false;
            }
            crate::physical::inputs::buckets_intersect(summary.buckets, self.guest_buckets)
        }

        pub fn touches(&self, op: &Op) -> bool {
            if self.entries.is_empty() {
                return false;
            }
            let mut overlap = false;
            super::buffers::visit(op, |span, _| overlap |= self.overlaps(span));
            overlap
        }

        pub fn clear(&mut self) {
            self.entries.clear();
            self.guest_buckets = [0; 4];
            self.guest_min = u64::MAX;
            self.guest_max = 0;
        }

        pub fn merge(&mut self, other: Self) {
            if other.guest_min < other.guest_max {
                self.guest_min = self.guest_min.min(other.guest_min);
                self.guest_max = self.guest_max.max(other.guest_max);
                self.guest_buckets =
                    crate::physical::inputs::buckets_or(self.guest_buckets, other.guest_buckets);
            }
            for (buf, ranges) in other.entries {
                if let Some((_, existing)) = self.entries.iter_mut().find(|(b, _)| *b == buf) {
                    for range in ranges.into_iter() {
                        existing.insert(range.0, range.1);
                    }
                } else {
                    self.entries.push((buf, ranges));
                }
            }
        }
    }
}
pub(super) use batch::{Compare, ReportBatch};
pub(super) use cut::{Cause, FUSED_COMPARE, Work, Writes};

pub(super) type ReportWork = [u64; 11];
pub(super) const COHORT_WORK: std::ops::Range<usize> = 7..10;
pub(super) const TIMESTAMP_COPIES: usize = 10;

use super::tapes::data::Table;
use super::{
    buffers,
    encode::synchronize_buffers,
    rendering::{Cut, Rendering},
};
use crate::{Error, commands::Op, context::Context, hazards::Hazards, timestamp::Engine};
use ash::vk;
use batch::{Comparison, Target};
use std::sync::Arc;

pub(in crate::program) struct Deferred {
    batches: Vec<batch::Batch>,
    items: usize,
    engine: Option<Arc<Engine>>,
    writes: Writes,
}

impl Deferred {
    pub fn writes(&self) -> &Writes {
        &self.writes
    }

    pub fn merge(&mut self, other: Self) {
        self.items += other.items;
        if self.engine.is_none() {
            self.engine = other.engine;
        }
        self.writes.merge(other.writes);
        for batch in other.batches {
            if let Some(last) = self.batches.last_mut() {
                if let Err(batch) = last.try_merge(batch) {
                    self.batches.push(batch);
                }
            } else {
                self.batches.push(batch);
            }
        }
    }
}

pub(in crate::program) fn compile_deferred(
    ctx: &Arc<Context>,
    deferred: Deferred,
    tail_host_raw_release: bool,
    revision: u64,
) -> Result<crate::Program, Error> {
    use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};
    let mut chain = super::stream::commands::Chain::new(
        ctx,
        None,
        vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT,
    );
    let mut pending = Pending {
        batches: deferred.batches,
        items: deferred.items,
        engine: deferred.engine,
        writes: deferred.writes,
        ..Pending::default()
    };
    let mut rendering = Rendering::default();
    let mut buffer_work = [0u64; 4];
    chain.segment(|cmd| {
        pending.resolve(
            ctx,
            cmd,
            Target::Deferred(P::COMPUTE_SHADER | P::ALL_TRANSFER | P::CLEAR),
            &mut rendering,
            &mut buffer_work,
            Cause::Finish,
            None,
        )?;
        if tail_host_raw_release {
            let memory = vk::MemoryBarrier2::default()
                .src_stage_mask(P::COMPUTE_SHADER | P::COPY | P::CLEAR)
                .src_access_mask(A::SHADER_STORAGE_WRITE | A::TRANSFER_WRITE)
                .dst_stage_mask(P::HOST)
                .dst_access_mask(A::HOST_READ);
            unsafe {
                ctx.vk.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().memory_barriers(std::slice::from_ref(&memory)),
                );
            }
        }
        Ok(())
    })?;
    Ok(super::Compiled::from_deferred_outputs(
        ctx,
        chain.finish(),
        pending.work,
        pending.report_work,
        pending.reports,
        buffer_work,
        revision,
    ))
}

#[derive(Default)]
pub(super) struct Pending {
    batches: Vec<batch::Batch>,
    items: usize,
    last_reset: Option<usize>,
    engine: Option<Arc<Engine>>,
    retained: vk::PipelineStageFlags2,
    writes: Writes,
    // Sample reports, timestamps, resets, physical flushes, peak pending items.
    pub work: Work,
    // Dispatches, WAIT copies, query values, table bytes, peak steps, cap/large
    // splits, parallel chunks and lanes, ordered chunks due to aliasing, timestamp WAIT copies.
    pub report_work: ReportWork,
    pub reports: Vec<ReportBatch>,
    pub tables: Vec<Table>,
}

impl Pending {
    pub fn retained(engine: Option<&Arc<Engine>>, stages: vk::PipelineStageFlags2) -> Self {
        Self {
            engine: engine.cloned(),
            retained: stages,
            ..Self::default()
        }
    }

    pub fn before(&self, op: &Op, gate: Option<&crate::predicate::Gate>) -> Option<Cause> {
        if self.items == 0 {
            return None;
        }
        if gate
            .and_then(|gate| gate.read_for(op))
            .is_some_and(|read| self.writes.overlaps(&read.span))
        {
            return Some(Cause::Gate);
        }
        match op {
            Op::Launch(launch) if launch.draw().is_some() => self.before_launch(launch, gate),
            Op::Launch(_) => self.writes.touches(op).then_some(Cause::Dispatch),
            Op::Compare(_) => self.writes.touches(op).then_some(Cause::Compare),
            Op::Copy { .. } | Op::CopyRegions(_) | Op::Fill { .. } => {
                self.writes.touches(op).then_some(Cause::Transfer)
            }
            Op::Barrier(barrier) => barrier.global_scope().then_some(Cause::Barrier),
            Op::HostRaw(_) | Op::HostRead(_) | Op::EventSignal(_) => Some(Cause::Observation),
            // These representation transfers list their exact raw side.
            Op::Image(_)
            | Op::Regions(_)
            | Op::TileTransfer(_)
            | Op::ReadBlocks(_)
            | Op::Astc(_) => self.writes.touches(op).then_some(Cause::AliasOrOpaque),
            Op::Clear(_)
            | Op::ColorMask(_)
            | Op::StencilMask(_)
            | Op::ClearTexture(_)
            | Op::CopyImage(_)
            | Op::InitializeImage(_) => None,
            // Standalone sample reductions and opaque helpers keep the cut.
            Op::SampleReduce(_) | Op::Scene(_) => Some(Cause::AliasOrOpaque),
            Op::Timestamp(_) | Op::SampleReport(..) | Op::SampleBoundary(..) => {
                unreachable!("semantic output is queued before consumer qualification")
            }
        }
    }

    #[inline]
    pub fn before_launch(
        &self,
        launch: &crate::execute::Launch,
        gate: Option<&crate::predicate::Gate>,
    ) -> Option<Cause> {
        if self.items == 0 {
            return None;
        }
        if gate.is_some_and(|gate| self.writes.overlaps(&gate.read().span)) {
            return Some(Cause::Gate);
        }
        if !self
            .writes
            .may_overlap_guest_summary(launch.guest_summary())
        {
            return None;
        }
        launch
            .try_visit_buffer_uses(|u| {
                if self.writes.overlaps(u.span) {
                    std::ops::ControlFlow::Break(())
                } else {
                    std::ops::ControlFlow::Continue(())
                }
            })
            .is_break()
            .then_some(Cause::Draw)
    }

    pub fn has_pending(&self) -> bool {
        self.items != 0
    }

    pub fn take_deferred(&mut self) -> Option<Deferred> {
        if self.items == 0 {
            return None;
        }
        let items = std::mem::take(&mut self.items);
        self.last_reset = None;
        let batches = std::mem::take(&mut self.batches);
        let engine = self.engine.take();
        let writes = std::mem::take(&mut self.writes);
        Some(Deferred {
            batches,
            items,
            engine,
            writes,
        })
    }

    pub fn observes(&self, spans: &[crate::allocation::Span]) -> bool {
        self.items != 0 && spans.iter().any(|span| self.writes.overlaps(span))
    }

    pub fn flush(
        &mut self,
        ctx: &Context,
        cmd: vk::CommandBuffer,
        seen: &mut Hazards,
        rendering: &mut Rendering<'_>,
        buffer_work: &mut [u64; 4],
        cause: Cause,
        compare: Option<&Op>,
    ) -> Result<bool, Error> {
        let compare = if let Some(op @ Op::Compare(comparison)) = compare {
            let span = comparison.result();
            comparison.batchable().then(|| {
                Comparison::Ordinary(
                    op,
                    comparison.table_words(span.buffer.address + span.offset),
                )
            })
        } else {
            None
        };
        self.resolve(
            ctx,
            cmd,
            Target::Ordinary(seen),
            rendering,
            buffer_work,
            cause,
            compare,
        )
    }

    pub fn flush_retained(
        &mut self,
        ctx: &Arc<Context>,
        cmd: vk::CommandBuffer,
        rendering: &mut Rendering<'_>,
        buffer_work: &mut [u64; 4],
        cause: Cause,
        compare: Option<Compare>,
    ) -> Result<bool, Error> {
        self.resolve(
            ctx,
            cmd,
            Target::Retained(ctx, self.retained),
            rendering,
            buffer_work,
            cause,
            compare.map(Comparison::Retained),
        )
    }

    fn resolve(
        &mut self,
        ctx: &Context,
        cmd: vk::CommandBuffer,
        mut target: Target<'_>,
        rendering: &mut Rendering<'_>,
        buffer_work: &mut [u64; 4],
        cause: Cause,
        mut compare: Option<Comparison<'_>>,
    ) -> Result<bool, Error> {
        if self.items == 0 {
            return Ok(false);
        }
        cut::flush(&mut self.work, cause, rendering.active());
        rendering.end(ctx, cmd, Cut::QueryOutput);
        self.items = 0;
        self.last_reset = None;
        let batches = std::mem::take(&mut self.batches);
        let single_batch = batches.len() == 1;
        let last = batches.len() - 1;
        let mut compared = false;
        for (at, batch) in batches.into_iter().enumerate() {
            let compare = if at == last { compare.take() } else { None };
            compared = batch.publish(
                ctx,
                cmd,
                self,
                &mut target,
                buffer_work,
                compare,
                single_batch,
            )?;
        }
        self.writes.clear();
        if matches!(target, Target::Ordinary(_) | Target::Deferred(_)) {
            self.engine = None;
        }
        self.work[FUSED_COMPARE] += u64::from(compared);
        Ok(compared)
    }
}
