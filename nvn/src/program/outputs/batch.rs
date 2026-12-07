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

pub(super) const MAX_ROWS: usize = 2048;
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
    // Direct 1:1 query -> counter overwrite destination when reset=true & count=1.
    pub direct_counter: Option<Span>,
    // One counter-only row already owns a contiguous run of original results.
    pub dense: bool,
}

pub(super) enum Target<'a> {
    Ordinary(&'a mut Hazards),
    Retained(&'a Arc<Context>, P),
    Deferred(P),
}

impl Target<'_> {
    fn resolve_queries(
        &mut self,
        ctx: &Context,
        cmd: vk::CommandBuffer,
        uses: &[Use],
        queries: Vec<copies::Copy>,
        buffer_work: &mut [u64; 4],
    ) -> (u64, u64, u64) {
        let (acquire, retained) = match self {
            Self::Ordinary(seen) => (
                seen.access(|visit| {
                    for use_ in uses {
                        visit(&use_.span, use_.scope);
                    }
                }),
                None,
            ),
            Self::Retained(_, stages) => (
                Default::default(),
                Some(
                    vk::MemoryBarrier2::default()
                        .src_stage_mask(*stages)
                        .src_access_mask(A::MEMORY_WRITE)
                        .dst_stage_mask(P::COMPUTE_SHADER)
                        .dst_access_mask(A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE),
                ),
            ),
            Self::Deferred(stages) => (
                Default::default(),
                Some(
                    vk::MemoryBarrier2::default()
                        .src_stage_mask(*stages)
                        .src_access_mask(A::SHADER_WRITE | A::TRANSFER_WRITE)
                        .dst_stage_mask(P::COMPUTE_SHADER)
                        .dst_access_mask(A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE),
                ),
            ),
        };
        copies::record(ctx, cmd, queries, acquire, retained, buffer_work)
    }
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

    pub fn try_merge(&mut self, mut other: Self) -> Result<(), Self> {
        if self.count() + other.count() > MAX_ROWS
            || self.copies.len() + other.copies.len() > MAX_QUERY_VALUES
        {
            return Err(other);
        }
        let ptr_base = self.pointers.len() as u64;
        if ptr_base != 0 {
            for row in other.words.chunks_exact_mut(8) {
                if row[6] > 1 {
                    row[5] += ptr_base;
                }
            }
        }
        self.words.extend(other.words);
        self.pointers.extend(other.pointers);
        self.copies.extend(other.copies);
        self.uses.extend(other.uses);
        self.patches.extend(other.patches);
        self.reset = None;
        self.dense = false;
        self.direct_counter = None;
        Ok(())
    }

    pub fn publish(
        mut self,
        ctx: &Context,
        cmd: vk::CommandBuffer,
        pending: &mut Pending,
        target: &mut Target<'_>,
        buffer_work: &mut [u64; 4],
        comparison: Option<Comparison<'_>>,
        single_batch: bool,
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
                Target::Deferred(stages) => {
                    data::memory(
                        ctx,
                        cmd,
                        *stages,
                        A::SHADER_WRITE | A::TRANSFER_WRITE,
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
        let engine = pending
            .engine
            .as_ref()
            .ok_or(Error::Invalid("native tape report engine"))?;
        if comparison.is_none() && self.dense {
            // Direct 1:1 query -> counter overwrite skips raw scratch, COPY->COMPUTE
            // barrier, and reports.comp compute dispatch completely when the entire
            // flush is one isolated query.
            if single_batch
                && self.words[0] == 0
                && self.words[6] == 1
                && self.copies.len() == 1
                && let Some(counter) = self.direct_counter.take()
            {
                let copy = &self.copies[0];
                let scope = Scope::new(P::COPY, A::TRANSFER_WRITE, true);
                match target {
                    Target::Ordinary(seen) => {
                        let dependencies = seen.access(|visit| visit(&counter, scope));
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
                    Target::Deferred(stages) => {
                        data::memory(
                            ctx,
                            cmd,
                            *stages,
                            A::SHADER_WRITE | A::TRANSFER_WRITE,
                            scope.stages,
                            scope.access,
                        );
                        buffer_work[1] += 1;
                    }
                }
                unsafe {
                    ctx.vk.cmd_copy_query_pool_results(
                        cmd,
                        copy.pool,
                        copy.slot,
                        1,
                        counter.buffer.handle,
                        counter.offset,
                        8,
                        vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WAIT,
                    );
                }
                pending.report_work[1] += 1;
                pending.report_work[2] += 1;
                pending.report_work[4] = pending.report_work[4].max(1);
                return Ok(false);
            }
            // Original query pages already provide dense storage. The fixed
            // counter and query owners survive this recording and tape replay;
            // guest report destinations and fused comparisons keep their tables.
            let (copy_calls, query_values, _) =
                target.resolve_queries(ctx, cmd, &self.uses, self.copies, buffer_work);
            engine.sum_commands(
                cmd,
                self.words[1],
                if self.words[6] == 1 {
                    self.words[5]
                } else {
                    self.pointers[0]
                },
                self.words[6] as u32,
                self.words[0] == 0,
            );
            pending.report_work[0] += 1;
            pending.report_work[1] += copy_calls;
            pending.report_work[2] += query_values;
            pending.report_work[4] = pending.report_work[4].max(1);
            return Ok(false);
        }
        let comparison = comparison.filter(|_| self.count() < MAX_ROWS);
        let compared = comparison.is_some();
        let count = self.count() + usize::from(compared);
        for row in self.words.chunks_exact_mut(8) {
            if row[6] > 1 {
                row[5] += count as u64 * 8;
            }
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
        let address = match target {
            Target::Ordinary(_) | Target::Deferred(_) => {
                let table = engine.report_data(&self.words)?;
                let address = table.buffer.address + table.offset;
                pending.reports.push(table);
                address
            }
            Target::Retained(owner, _) => {
                let table = Table::capture(owner, self.words, self.patches, cohort)?;
                let address = table.address();
                pending.tables.push(table);
                address
            }
        };
        // Admit all rows together before replacing any prior writer history.
        // Retained guest addresses stay patched shader operands, so only their
        // admitted access domains belong to the reusable native dependency.
        let (copy_calls, query_values, timestamp_copies) =
            target.resolve_queries(ctx, cmd, &self.uses, self.copies, buffer_work);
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
