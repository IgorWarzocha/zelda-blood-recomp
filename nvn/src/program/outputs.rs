//! Query samples stay at their source positions. Their private resolve/copy
//! implementations execute before the first overlapping buffer consumer, alias
//! or opaque effect, or physical completion. Disjoint buffer transfers and known
//! dependency domains do not observe them. Queue/host observations are physical
//! cuts, so no unresolved guest output escapes a recording.
mod batch;
pub(super) mod copies;
pub(super) mod step;
pub(super) use batch::ReportBatch;

use super::{
    buffers,
    encode::synchronize_buffers,
    rendering::{Cut, Rendering},
};
use crate::{
    Error,
    commands::Op,
    context::Context,
    hazards::{Hazards, Ranges},
    samples::{Boundary, Recording, Reduction},
    timestamp::Batch,
};
use ash::vk;
use std::{collections::HashMap, sync::Arc};

struct Item<'a, 'b> {
    op: &'a Op,
    timestamp: Option<&'b Batch>,
    reduction: Option<Arc<Reduction>>,
}

#[derive(Default)]
pub(super) struct Pending<'a, 'b> {
    items: Vec<Item<'a, 'b>>,
    writes: HashMap<vk::Buffer, Ranges>,
    // Sample reports, timestamps, resets, physical flushes, peak pending items.
    pub work: [u64; 5],
    // Dispatches, WAIT copies, query values, table bytes, peak steps, cap/large splits.
    pub report_work: [u64; 7],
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
        buffers::visit(op, |span, scope| {
            if scope.write {
                self.writes
                    .entry(span.buffer.handle)
                    .or_default()
                    .insert(span.offset, span.offset + span.len);
            }
        });
        self.items.push(Item {
            op,
            timestamp,
            reduction,
        });
        self.work[4] = self.work[4].max(self.items.len() as u64);
        Ok(true)
    }

    pub fn before(&self, op: &Op) -> bool {
        if self.items.is_empty() {
            return false;
        }
        if let Op::Launch(launch) = op
            && launch.draw().is_some()
        {
            return self.before_launch(launch);
        }
        if matches!(op, Op::Copy { .. } | Op::Fill { .. }) {
            let mut overlap = false;
            buffers::visit(op, |span, _| {
                overlap |= self
                    .writes
                    .get(&span.buffer.handle)
                    .is_some_and(|ranges| ranges.overlaps(span.offset, span.offset + span.len));
            });
            return overlap;
        }
        if let Op::Barrier(barrier) = op {
            return barrier.global_scope();
        }
        // Includes alias representation transfers: if a deferred raw output
        // is consumed through an image, its original ordered alias bridge
        // must complete here before that image is read or partially written.
        true
    }

    pub fn before_launch(&self, launch: &crate::execute::Launch) -> bool {
        !self.items.is_empty()
            && launch.buffer_uses().iter().any(|u| {
                self.writes
                    .get(&u.span.buffer.handle)
                    .is_some_and(|ranges| {
                        ranges.overlaps(u.span.offset, u.span.offset + u.span.len)
                    })
            })
    }

    pub fn flush(
        &mut self,
        ctx: &Context,
        cmd: vk::CommandBuffer,
        seen: &mut Hazards,
        rendering: &mut Rendering<'_>,
        buffer_work: &mut [u64; 4],
    ) -> Result<(), Error> {
        if self.items.is_empty() {
            return Ok(());
        }
        rendering.end(ctx, cmd, Cut::QueryOutput);
        self.work[3] += 1;
        let engine = self
            .items
            .iter()
            .find_map(|item| item.timestamp.map(|batch| batch.engine().clone()));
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
            recorder.flush()?;
        } else {
            // Counter-only streams do not require a calibrated timestamp engine.
            // The normal report path above always has its original engine.
            for item in self.items.drain(..) {
                let uses = buffers::uses(item.op);
                let dependencies = seen.dependencies(&uses);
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
                seen.record(&uses);
            }
        }
        self.writes.clear();
        Ok(())
    }
}
