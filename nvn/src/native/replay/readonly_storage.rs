//! Immutable input coverage and content-shared chunks for native pool seeds.
use super::{Error, Executor, Range, Runtime};
use crate::native::asynchronous::CapturedInputPart;
mod chunks;
mod generations;
mod plan;
mod values;

#[derive(Default)]
pub(in crate::native::replay) struct Cache {
    chunks: chunks::Chunks,
}

impl Executor {
    pub(super) fn queued_pool_inputs(
        &self,
        runtime: &Runtime,
        range: Range,
    ) -> Result<Vec<CapturedInputPart>, Error> {
        Ok(self.queued_input_plan(runtime, range)?.copies)
    }

    pub(super) fn queued_candidate_available(
        &self,
        runtime: &Runtime,
        range: Range,
    ) -> Result<bool, Error> {
        Ok(self.queued_input_plan(runtime, range)?.gpu_fully_owned())
    }

    pub(super) fn queued_candidate_coverage(
        &self,
        runtime: &Runtime,
        range: Range,
    ) -> Result<(bool, [u64; 3], Vec<CapturedInputPart>), Error> {
        let plan = self.queued_input_plan(runtime, range)?;
        let mut bytes = [0; 3];
        for part in &plan.copies {
            bytes[usize::from(part.completed_gpu)] += part.output.end - part.output.start;
        }
        bytes[2] = plan.gpu.iter().map(|r| r.end - r.start).sum();
        Ok((plan.gpu_fully_owned(), bytes, plan.copies))
    }
}
