//! Query samples stay at their source positions. Their private resolve/copy
//! implementations execute before the first overlapping buffer consumer, alias
//! or opaque effect, or physical completion. Disjoint buffer transfers and known
//! dependency domains do not observe them. Queue/host observations are physical
//! cuts, so no unresolved guest output escapes a recording.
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
            return launch.buffer_uses().iter().any(|u| {
                self.writes
                    .get(&u.span.buffer.handle)
                    .is_some_and(|ranges| {
                        ranges.overlaps(u.span.offset, u.span.offset + u.span.len)
                    })
            });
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

    pub fn flush(
        &mut self,
        ctx: &Context,
        cmd: vk::CommandBuffer,
        seen: &mut Hazards,
        rendering: &mut Rendering<'_>,
        buffer_work: &mut [u64; 4],
    ) {
        if self.items.is_empty() {
            return;
        }
        rendering.end(ctx, cmd, Cut::QueryOutput);
        self.work[3] += 1;
        for item in self.items.drain(..) {
            let uses = buffers::uses(item.op);
            let dependencies = seen.dependencies(&uses);
            synchronize_buffers(ctx, cmd, &dependencies, buffer_work);
            if let Some(reduction) = &item.reduction {
                reduction.record(cmd);
            }
            match item.op {
                Op::Timestamp(report) => item.timestamp.unwrap().resolve(cmd, report),
                Op::SampleReport(owner, report) => {
                    item.timestamp.unwrap().resolve(cmd, report);
                    copy_count(ctx, cmd, owner.words(), &report.dst);
                }
                Op::SampleBoundary(owner, Boundary::Reset) => {
                    let span = owner.words();
                    unsafe {
                        ctx.vk
                            .cmd_fill_buffer(cmd, span.buffer.handle, span.offset, span.len, 0);
                    }
                }
                Op::SampleBoundary(_, Boundary::Report) => {}
                _ => unreachable!("queued semantic output"),
            }
            seen.record(&uses);
        }
        self.writes.clear();
    }
}

fn copy_count(
    ctx: &Context,
    cmd: vk::CommandBuffer,
    src: &crate::allocation::Span,
    dst: &crate::allocation::Span,
) {
    use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};
    let barrier = |span: &crate::allocation::Span, src_stage, src_access, dst_access| {
        vk::BufferMemoryBarrier2::default()
            .buffer(span.buffer.handle)
            .offset(span.offset)
            .size(8)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .src_stage_mask(src_stage)
            .src_access_mask(src_access)
            .dst_stage_mask(P::COPY)
            .dst_access_mask(dst_access)
    };
    // The timestamp converter writes the complete 16-byte record; the count
    // then replaces its first eight bytes. These are real ordered writes.
    let ready = [
        barrier(
            dst,
            P::COMPUTE_SHADER,
            A::SHADER_STORAGE_WRITE,
            A::TRANSFER_WRITE,
        ),
        barrier(
            src,
            P::COMPUTE_SHADER | P::ALL_TRANSFER,
            A::SHADER_STORAGE_WRITE | A::TRANSFER_WRITE,
            A::TRANSFER_READ,
        ),
    ];
    let region = [vk::BufferCopy {
        src_offset: src.offset,
        dst_offset: dst.offset,
        size: 8,
    }];
    unsafe {
        ctx.vk.cmd_pipeline_barrier2(
            cmd,
            &vk::DependencyInfo::default().buffer_memory_barriers(&ready),
        );
        ctx.vk
            .cmd_copy_buffer(cmd, src.buffer.handle, dst.buffer.handle, &region);
    }
}
