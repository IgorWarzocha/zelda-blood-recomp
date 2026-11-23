//! Owned, bounded helper work at an existing observer or completion cut.
use super::{
    COHORT_WORK, Item, ReportWork, TIMESTAMP_COPIES, cohort, copies, step::Step,
    synchronize_buffers,
};
use crate::{
    Error,
    allocation::Span,
    commands::Op,
    context::Context,
    hazards::{Hazards, Uses},
    samples::Boundary,
    timestamp::Engine,
};
use ash::vk;
use std::sync::Arc;

const MAX_STEPS: usize = 256;
const MAX_QUERY_VALUES: usize = 4096;

/// All physical addresses and query leases survive until the encoding retires.
pub(in crate::program) struct ReportBatch {
    _table: Span,
    _steps: Vec<Step>,
}

pub(super) struct Recorder<'a> {
    ctx: &'a Context,
    cmd: vk::CommandBuffer,
    engine: Arc<Engine>,
    seen: &'a mut Hazards,
    buffer_work: &'a mut [u64; 4],
    work: &'a mut ReportWork,
    completed: &'a mut Vec<ReportBatch>,
    steps: Vec<Step>,
    query_values: usize,
}

impl<'a> Recorder<'a> {
    pub fn new(
        ctx: &'a Context,
        cmd: vk::CommandBuffer,
        engine: Arc<Engine>,
        seen: &'a mut Hazards,
        buffer_work: &'a mut [u64; 4],
        work: &'a mut ReportWork,
        completed: &'a mut Vec<ReportBatch>,
    ) -> Self {
        Self {
            ctx,
            cmd,
            engine,
            seen,
            buffer_work,
            work,
            completed,
            steps: Vec::new(),
            query_values: 0,
        }
    }

    pub fn append(&mut self, item: Item<'_, '_>) -> Result<(), Error> {
        let (counter, report, reset) = match item.op {
            Op::SampleBoundary(owner, boundary) => (
                Some(owner.clone()),
                None,
                matches!(boundary, Boundary::Reset),
            ),
            Op::SampleReport(owner, report) => (
                Some(owner.clone()),
                Some((item.timestamp.unwrap().read(report), report.dst.clone())),
                false,
            ),
            Op::Timestamp(report) => (
                None,
                Some((item.timestamp.unwrap().read(report), report.dst.clone())),
                false,
            ),
            _ => unreachable!("queued semantic output"),
        };
        let count = item.reduction.as_ref().map_or(0, |r| r.queries().len());
        let mut first = 0;
        let stamp = usize::from(report.is_some());
        while count - first + stamp > MAX_QUERY_VALUES {
            let end = (first + MAX_QUERY_VALUES).min(count);
            self.work[6] += 1;
            self.push(Step {
                counter: counter.clone(),
                report: None,
                reduction: item.reduction.clone(),
                queries: first..end,
                reset: false,
            })?;
            first = end;
        }
        // A counter-only observation without new queries has no physical work.
        // Its original issue-ledger leading boundary is still retained separately.
        if reset || report.is_some() || first != count {
            self.push(Step {
                counter,
                report,
                reduction: item.reduction,
                queries: first..count,
                reset,
            })?;
        }
        Ok(())
    }

    fn push(&mut self, step: Step) -> Result<(), Error> {
        let values = step.query_values();
        if self.steps.len() == MAX_STEPS || self.query_values + values > MAX_QUERY_VALUES {
            self.work[5] += 1;
            self.flush()?;
        }
        self.query_values += values;
        self.steps.push(step);
        Ok(())
    }

    pub fn flush(&mut self) -> Result<(), Error> {
        self.finish(None)?;
        Ok(())
    }

    pub fn finish(&mut self, compare: Option<&Op>) -> Result<bool, Error> {
        let compared = if let Some(op @ Op::Compare(comparison)) = compare {
            let span = comparison.result();
            comparison
                .tape_words(span.buffer.address + span.offset)
                .map(|words| (op, words))
        } else {
            None
        };
        if compared.is_some() && self.steps.len() == MAX_STEPS {
            self.flush()?;
            return Ok(false);
        }
        if self.steps.is_empty() && compared.is_none() {
            return Ok(false);
        }
        let steps = std::mem::take(&mut self.steps);
        let values = std::mem::take(&mut self.query_values);
        let count = steps.len() + usize::from(compared.is_some());
        let mut words = Vec::with_capacity(count * 8 + values);
        let mut pointers = Vec::with_capacity(values);
        let mut copies = Vec::with_capacity(values);
        let mut uses = Uses::default();
        for step in &steps {
            step.track(&mut uses);
            step.encode(&mut words, &mut pointers, &mut copies);
        }
        let pointer_base = count as u64 * 8;
        for row in words.chunks_exact_mut(8) {
            row[5] += pointer_base;
        }
        if let Some((op, row)) = compared {
            super::buffers::visit(op, |span, scope| uses.add(span, scope));
            words.extend(row);
        }
        words.extend(pointers);
        if compared.is_none()
            && let Some(cohort) = cohort::Plan::append(&mut words, count)
        {
            for (sum, value) in self.work[COHORT_WORK].iter_mut().zip(cohort.work(&words)) {
                *sum += value;
            }
        }
        let bytes = words
            .iter()
            .flat_map(|word| word.to_ne_bytes())
            .collect::<Vec<_>>();
        let table = self.engine.report_data(&bytes)?;
        let uses = uses.finish();
        let dependencies = self.seen.dependencies(&uses);
        synchronize_buffers(self.ctx, self.cmd, &dependencies, self.buffer_work);
        let (copy_calls, query_values, timestamp_copies) =
            copies::record(self.ctx, self.cmd, copies, self.buffer_work);
        self.engine.report_commands(self.cmd, &table, count as u32);
        self.seen.record(&uses);
        self.work[0] += 1;
        self.work[1] += copy_calls;
        self.work[2] += query_values;
        self.work[3] += bytes.len() as u64;
        self.work[4] = self.work[4].max(count as u64);
        self.work[TIMESTAMP_COPIES] += timestamp_copies;
        self.completed.push(ReportBatch {
            _table: table,
            _steps: steps,
        });
        Ok(compared.is_some())
    }
}
