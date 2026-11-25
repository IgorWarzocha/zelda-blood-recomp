//! Owned, bounded helper work at an existing observer or completion cut.
use super::{
    COHORT_WORK, ReportWork, TIMESTAMP_COPIES, cohort, copies,
    step::{MAX_QUERY_VALUES, Step},
    synchronize_buffers,
};
use crate::{
    Error,
    allocation::Span,
    commands::Op,
    context::Context,
    hazards::{Hazards, Uses},
    timestamp::Engine,
};
use ash::vk;
use std::sync::Arc;

const MAX_STEPS: usize = 256;

/// Sources, sample Effects and timestamp Batches retain the original operands.
/// The table is the only additional storage owned by the physical encoding.
pub(in crate::program) type ReportBatch = Span;

pub(super) struct Recorder<'a, 'b> {
    ctx: &'a Context,
    cmd: vk::CommandBuffer,
    engine: Arc<Engine>,
    seen: &'a mut Hazards,
    buffer_work: &'a mut [u64; 4],
    work: &'a mut ReportWork,
    completed: &'a mut Vec<ReportBatch>,
    steps: Vec<Step<'b>>,
    query_values: usize,
}

impl<'a, 'b> Recorder<'a, 'b> {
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

    pub fn append(&mut self, mut step: Step<'b>) -> Result<(), Error> {
        while let Some(prefix) = step.prefix() {
            self.work[6] += 1;
            self.push(prefix)?;
        }
        self.push(step)
    }

    fn push(&mut self, step: Step<'b>) -> Result<(), Error> {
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
        self.completed.push(table);
        Ok(compared.is_some())
    }
}
