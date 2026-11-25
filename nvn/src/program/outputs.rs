//! Query samples stay at their source positions. Their private resolve/copy
//! implementations execute before the first overlapping buffer consumer, alias
//! or opaque effect, or physical completion. Disjoint buffer transfers and known
//! dependency domains do not observe them. Queue/host observations are physical
//! cuts, so no unresolved guest output escapes a recording.
mod batch;
pub(super) mod cohort;
pub(super) mod copies;
mod cut;
pub(super) mod step;
pub(super) use batch::ReportBatch;
pub(super) use cut::flush as count_flush;
pub(super) use cut::{Cause, FUSED_COMPARE, WORK, Work, Writes};

pub(super) type ReportWork = [u64; 11];
pub(super) const COHORT_WORK: std::ops::Range<usize> = 7..10;
pub(super) const TIMESTAMP_COPIES: usize = 10;

use super::{
    buffers,
    encode::synchronize_buffers,
    rendering::{Cut, Rendering},
};
use crate::{
    Error,
    commands::Op,
    context::Context,
    hazards::Hazards,
    samples::{Boundary, Recording, Reduction},
    timestamp::Batch,
};
use ash::vk;
use std::sync::Arc;

struct Item<'a, 'b> {
    op: &'a Op,
    timestamp: Option<&'b Batch>,
    reduction: Option<Arc<Reduction>>,
}

#[derive(Default)]
pub(super) struct Pending<'a, 'b> {
    items: Vec<Item<'a, 'b>>,
    writes: Writes,
    // Sample reports, timestamps, resets, physical flushes, peak pending items.
    pub work: Work,
    // Dispatches, WAIT copies, query values, table bytes, peak steps, cap/large
    // splits, parallel chunks and lanes, ordered chunks due to aliasing, timestamp WAIT copies.
    pub report_work: ReportWork,
    pub reports: Vec<ReportBatch>,
}

impl<'a, 'b> Pending<'a, 'b> {
    pub fn queue(
        &mut self,
        cmd: vk::CommandBuffer,
        op: &'a Op,
        timestamp: Option<&'b Batch>,
        samples: &mut Recording,
    ) -> Result<bool, Error> {
        let reduction = match op {
            Op::SampleReport(owner, report) => {
                self.work[0] += 1;
                // Exact source timestamp, before later draws or helper output.
                timestamp
                    .ok_or(Error::Invalid("sample report timestamp batch"))?
                    .sample(cmd, report);
                samples.observe(owner, Boundary::Report)?
            }
            Op::Timestamp(report) => {
                self.work[1] += 1;
                timestamp
                    .ok_or(Error::Invalid("retained timestamp batch"))?
                    .sample(cmd, report);
                None
            }
            Op::SampleBoundary(owner, boundary) => {
                self.work[2] += u64::from(matches!(boundary, Boundary::Reset));
                samples.observe(owner, *boundary)?
            }
            _ => return Ok(false),
        };
        if matches!(op, Op::SampleBoundary(_, Boundary::Report)) && reduction.is_none() {
            return Ok(true);
        }
        self.writes.record(op);
        self.items.push(Item {
            op,
            timestamp,
            reduction,
        });
        self.work[4] = self.work[4].max(self.items.len() as u64);
        Ok(true)
    }

    pub fn before(&self, op: &Op, gate: Option<&crate::predicate::Gate>) -> Option<Cause> {
        if self.items.is_empty() {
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
            Op::Copy { .. } | Op::Fill { .. } => self.writes.touches(op).then_some(Cause::Transfer),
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

    pub fn before_launch(
        &self,
        launch: &crate::execute::Launch,
        gate: Option<&crate::predicate::Gate>,
    ) -> Option<Cause> {
        if self.items.is_empty() {
            return None;
        }
        if gate.is_some_and(|gate| self.writes.overlaps(&gate.read().span)) {
            return Some(Cause::Gate);
        }
        launch
            .buffer_uses()
            .any(|u| self.writes.overlaps(&u.span))
            .then_some(Cause::Draw)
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
        if self.items.is_empty() {
            return Ok(false);
        }
        cut::flush(&mut self.work, cause, rendering.active());
        rendering.end(ctx, cmd, Cut::QueryOutput);
        let engine = self
            .items
            .iter()
            .find_map(|item| item.timestamp.map(|batch| batch.engine().clone()));
        let mut compared = false;
        if let Some(engine) = engine {
            let mut recorder = batch::Recorder::new(
                ctx,
                cmd,
                engine,
                seen,
                buffer_work,
                &mut self.report_work,
                &mut self.reports,
            );
            for item in self.items.drain(..) {
                recorder.append(item)?;
            }
            compared = recorder.finish(compare)?;
        } else {
            // Counter-only streams do not require a calibrated timestamp engine.
            // The normal report path above always has its original engine.
            for item in self.items.drain(..) {
                let uses = buffers::uses(item.op, None);
                let dependencies = seen.dependencies_iter(uses.iter());
                synchronize_buffers(ctx, cmd, &dependencies, buffer_work);
                if let Some(reduction) = &item.reduction {
                    reduction.record(cmd);
                }
                if let Op::SampleBoundary(owner, Boundary::Reset) = item.op {
                    let span = owner.words();
                    unsafe {
                        ctx.vk
                            .cmd_fill_buffer(cmd, span.buffer.handle, span.offset, span.len, 0);
                    }
                }
                seen.record_iter(uses.iter());
            }
        }
        self.writes.clear();
        self.work[FUSED_COMPARE] += u64::from(compared);
        Ok(compared)
    }
}
