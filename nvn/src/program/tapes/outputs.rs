//! Stable report tables retain private query operands. Only current guest
//! destinations are patched, and their owning Spans leave with the pending Step.
use super::data::{self, Patch, Table};
use crate::{
    Error,
    commands::Op,
    context::Context,
    program::{
        outputs::{
            COHORT_WORK, Cause, FUSED_COMPARE, ReportWork, TIMESTAMP_COPIES, Work, copies,
            count_flush, step::Step,
        },
        rendering::{Cut, Rendering},
    },
    samples::{Boundary, Recording},
    timestamp::{Batch, Engine},
};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};
use std::sync::Arc;

const MAX_STEPS: usize = 256;
const MAX_QUERY_VALUES: usize = 4096;

pub(super) struct Pending {
    engine: Arc<Engine>,
    buffer_stages: P,
    steps: Vec<(usize, Step)>,
    pending_items: usize,
    pub work: Work,
    pub report_work: ReportWork,
    pub tables: Vec<Table>,
}
impl Pending {
    pub fn new(engine: Arc<Engine>, buffer_stages: P) -> Self {
        Self {
            engine,
            buffer_stages,
            steps: Vec::new(),
            pending_items: 0,
            work: [0; super::super::outputs::WORK],
            report_work: ReportWork::default(),
            tables: Vec::new(),
        }
    }

    pub fn queue(
        &mut self,
        cmd: vk::CommandBuffer,
        entry: usize,
        op: &Op,
        timestamp: Option<&Batch>,
        samples: &mut Recording,
    ) -> Result<(), Error> {
        let engine = &self.engine;
        let read = |report: &crate::timestamp::Report| {
            let batch = timestamp.ok_or(Error::Invalid("native tape timestamp batch"))?;
            if !Arc::ptr_eq(batch.engine(), engine) {
                return Err(Error::Invalid("native tape timestamp engine"));
            }
            // Sampling remains at the original operation, before deferred
            // output dependencies or any later guest draw.
            batch.sample(cmd, report);
            Ok((batch.read(report), report.dst.clone()))
        };
        let (counter, report, reduction, reset) = match op {
            Op::SampleReport(owner, report) => {
                self.work[0] += 1;
                let report = read(report)?;
                let reduction = samples.observe(owner, Boundary::Report)?;
                (Some(owner.clone()), Some(report), reduction, false)
            }
            Op::Timestamp(report) => {
                self.work[1] += 1;
                (None, Some(read(report)?), None, false)
            }
            Op::SampleBoundary(owner, boundary) => {
                self.work[2] += u64::from(matches!(boundary, Boundary::Reset));
                (
                    Some(owner.clone()),
                    None,
                    samples.observe(owner, *boundary)?,
                    matches!(boundary, Boundary::Reset),
                )
            }
            _ => return Err(Error::Invalid("non-output in native tape report queue")),
        };
        let count = reduction.as_ref().map_or(0, |r| r.queries().len());
        if !reset && report.is_none() && count == 0 {
            return Ok(());
        }
        self.pending_items += 1;
        self.work[4] = self.work[4].max(self.pending_items as u64);
        let stamp = usize::from(report.is_some());
        let mut first = 0;
        while count - first + stamp > MAX_QUERY_VALUES {
            let end = (first + MAX_QUERY_VALUES).min(count);
            self.report_work[6] += 1;
            self.steps.push((
                entry,
                Step {
                    counter: counter.clone(),
                    report: None,
                    reduction: reduction.clone(),
                    queries: first..end,
                    reset: false,
                },
            ));
            first = end;
        }
        // The issue ledger still sees empty observations. Only their absent
        // physical reduction disappears from the command table.
        if reset || report.is_some() || first != count {
            self.steps.push((
                entry,
                Step {
                    counter,
                    report,
                    reduction,
                    queries: first..count,
                    reset,
                },
            ));
        }
        Ok(())
    }

    pub fn flush(
        &mut self,
        ctx: &Arc<Context>,
        cmd: vk::CommandBuffer,
        rendering: &mut Rendering<'_>,
        buffer_work: &mut [u64; 4],
        cause: Cause,
        compare: Option<Compare>,
    ) -> Result<bool, Error> {
        if self.pending_items == 0 {
            return Ok(false);
        }
        count_flush(&mut self.work, cause, rendering.active());
        rendering.end(ctx, cmd, Cut::QueryOutput);
        self.pending_items = 0;
        let mut chunk = Vec::new();
        let mut values = 0;
        for item in std::mem::take(&mut self.steps) {
            let required = item.1.query_values();
            if chunk.len() == MAX_STEPS || values + required > MAX_QUERY_VALUES {
                self.report_work[5] += 1;
                self.record(ctx, cmd, &chunk, None, buffer_work)?;
                chunk.clear();
                values = 0;
            }
            values += required;
            chunk.push(item);
        }
        if compare.is_some() && chunk.len() == MAX_STEPS {
            self.record(ctx, cmd, &chunk, None, buffer_work)?;
            return Ok(false);
        }
        self.record(ctx, cmd, &chunk, compare, buffer_work)?;
        self.work[FUSED_COMPARE] += u64::from(compare.is_some());
        Ok(compare.is_some())
    }

    fn record(
        &mut self,
        ctx: &Arc<Context>,
        cmd: vk::CommandBuffer,
        steps: &[(usize, Step)],
        compare: Option<Compare>,
        buffer_work: &mut [u64; 4],
    ) -> Result<(), Error> {
        if steps.is_empty() {
            return Ok(());
        }
        let mut words = Vec::with_capacity(steps.len() * 8);
        let mut pointers = Vec::new();
        let mut copies = Vec::new();
        let mut patches = Vec::new();
        for (entry, step) in steps {
            if step.report.is_some() {
                patches.push(Patch::Report {
                    entry: *entry,
                    word: words.len() + 2,
                });
            }
            step.encode(&mut words, &mut pointers, &mut copies);
        }
        let count = steps.len() + usize::from(compare.is_some());
        let pointer_base = count as u64 * 8;
        for row in words.chunks_exact_mut(8) {
            row[5] += pointer_base;
        }
        if let Some(compare) = compare {
            patches.push(Patch::Compare {
                entry: compare.entry,
                word: words.len(),
                mirror: compare.mirror,
            });
            words.extend(compare.words);
        }
        words.extend(pointers);
        let table = if compare.is_some() {
            Table::new(ctx, &words, patches)?
        } else {
            Table::reports(ctx, words, patches, count)?
        };
        data::memory(
            ctx,
            cmd,
            self.buffer_stages,
            A::MEMORY_WRITE,
            P::COMPUTE_SHADER,
            A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE,
        );
        // No fixed current guest buffer handle or range enters the dependency.
        buffer_work[1] += 1;
        let (copy_calls, query_values, timestamp_copies) =
            copies::record(ctx, cmd, copies, buffer_work);
        self.engine
            .report_commands_address(cmd, table.address(), count as u32);
        self.report_work[0] += 1;
        self.report_work[1] += copy_calls;
        self.report_work[2] += query_values;
        self.report_work[3] += table.input_bytes();
        self.report_work[4] = self.report_work[4].max(count as u64);
        self.report_work[TIMESTAMP_COPIES] += timestamp_copies;
        for (sum, value) in self.report_work[COHORT_WORK]
            .iter_mut()
            .zip(table.cohort_work())
        {
            *sum += value;
        }
        self.tables.push(table);
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(super) struct Compare {
    pub entry: usize,
    pub mirror: u64,
    pub words: [u64; 8],
}
