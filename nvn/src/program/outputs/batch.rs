//! Original observations append bounded native rows. Publication chooses only
//! the physical table owner and its dependency domain.
use super::{COHORT_WORK, Pending, TIMESTAMP_COPIES, cohort, copies, synchronize_buffers};
use crate::{
    Error,
    allocation::Span,
    commands::Op,
    context::Context,
    hazards::{Hazards, Scope, Use},
    program::tapes::data::{self, Patch, Table},
};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};
use std::sync::Arc;

pub(super) const MAX_ROWS: usize = 256;
pub(super) const MAX_QUERY_VALUES: usize = 4096;

/// Sources, sample Effects and timestamp Batches retain the original operands.
/// The table is the only additional storage owned by the physical encoding.
pub(in crate::program) type ReportBatch = Span;

#[derive(Default)]
pub(super) struct Batch {
    pub words: Vec<u64>,
    pub pointers: Vec<u64>,
    pub copies: Vec<copies::Copy>,
    uses: Vec<Use>,
    pub patches: Vec<Patch>,
    // Counter identity is fixed by the original sample owner, including tapes.
    pub reset: Option<Span>,
}

pub(super) enum Target<'a> {
    Ordinary(&'a mut Hazards),
    Retained(&'a Arc<Context>, P),
}

pub(in crate::program) struct Compare {
    pub entry: usize,
    pub words: [u64; 8],
}

pub(super) enum Comparison<'a> {
    Ordinary(&'a Op, [u64; 8]),
    Retained(Compare),
}

impl Batch {
    pub fn use_buffer(&mut self, span: &Span, scope: Scope) {
        if span.len != 0
            && !self.uses.last().is_some_and(|last| {
                Arc::ptr_eq(&last.span.buffer, &span.buffer)
                    && last.span.offset == span.offset
                    && last.span.len == span.len
                    && last.scope == scope
            })
        {
            self.uses.push(Use {
                span: span.clone(),
                scope,
            });
        }
    }

    pub fn count(&self) -> usize {
        self.words.len() / 8
    }

    pub fn publish(
        mut self,
        ctx: &Context,
        cmd: vk::CommandBuffer,
        pending: &mut Pending,
        target: &mut Target<'_>,
        buffer_work: &mut [u64; 4],
        comparison: Option<Comparison<'_>>,
    ) -> Result<bool, Error> {
        // An isolated reset has no query input or timestamp conversion. Keep
        // the native fill instead of uploading a table and dispatching the report shader.
        // A fused comparison or a real report cohort still uses one dispatch.
        if comparison.is_none()
            && let Some(reset) = self.reset.take()
        {
            let scope = Scope::new(P::CLEAR, A::TRANSFER_WRITE, true);
            match target {
                Target::Ordinary(seen) => {
                    let dependencies = seen.access(|visit| visit(&reset, scope));
                    synchronize_buffers(ctx, cmd, &dependencies, buffer_work);
                }
                Target::Retained(_, stages) => {
                    data::memory(
                        ctx,
                        cmd,
                        *stages,
                        A::MEMORY_WRITE,
                        scope.stages,
                        scope.access,
                    );
                    buffer_work[1] += 1;
                }
            }
            unsafe {
                ctx.vk
                    .cmd_fill_buffer(cmd, reset.buffer.handle, reset.offset, reset.len, 0);
            }
            return Ok(false);
        }
        let comparison = comparison.filter(|_| self.count() < MAX_ROWS);
        let compared = comparison.is_some();
        let count = self.count() + usize::from(compared);
        for row in self.words.chunks_exact_mut(8) {
            row[5] += count as u64 * 8;
        }
        if let Some(comparison) = comparison {
            let words = match comparison {
                Comparison::Ordinary(op, words) => {
                    super::buffers::visit(op, |span, scope| self.use_buffer(span, scope));
                    words
                }
                Comparison::Retained(compare) => {
                    self.patches.push(Patch::Compare {
                        entry: compare.entry,
                        word: self.words.len() + 1,
                    });
                    compare.words
                }
            };
            self.words.extend(words);
        }
        self.words.extend(self.pointers);
        let cohort = (!compared)
            .then(|| cohort::Plan::append(&mut self.words, count))
            .flatten();
        let cohort_work = cohort
            .as_ref()
            .map_or([0; 3], |plan| plan.work(&self.words));
        let bytes = self.words.len() as u64 * 8;
        let engine = pending
            .engine
            .as_ref()
            .ok_or(Error::Invalid("native tape report engine"))?;
        let address = match target {
            Target::Ordinary(seen) => {
                let table = engine.report_data(&self.words)?;
                // All rows describe this one report dispatch. Hazards admits
                // them together before replacing any prior writer history.
                let dependencies = seen.access(|visit| {
                    for use_ in &self.uses {
                        visit(&use_.span, use_.scope);
                    }
                });
                synchronize_buffers(ctx, cmd, &dependencies, buffer_work);
                let address = table.buffer.address + table.offset;
                pending.reports.push(table);
                address
            }
            Target::Retained(owner, stages) => {
                let table = Table::capture(owner, self.words, self.patches, cohort)?;
                // Current guest addresses are patched operands, never fixed
                // buffer handles in a reusable native dependency.
                data::memory(
                    ctx,
                    cmd,
                    *stages,
                    A::MEMORY_WRITE,
                    P::COMPUTE_SHADER,
                    A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE,
                );
                buffer_work[1] += 1;
                let address = table.address();
                pending.tables.push(table);
                address
            }
        };
        let (copy_calls, query_values, timestamp_copies) =
            copies::record(ctx, cmd, self.copies, buffer_work);
        engine.report_commands_address(cmd, address, count as u32);
        pending.report_work[0] += 1;
        pending.report_work[1] += copy_calls;
        pending.report_work[2] += query_values;
        pending.report_work[3] += bytes;
        pending.report_work[4] = pending.report_work[4].max(count as u64);
        pending.report_work[TIMESTAMP_COPIES] += timestamp_copies;
        for (sum, value) in pending.report_work[COHORT_WORK].iter_mut().zip(cohort_work) {
            *sum += value;
        }
        Ok(compared)
    }
}
