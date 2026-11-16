//! Original queued input authority and immutable physical source chunks.
use super::{Error, Executor, Range, Runtime};
use crate::native::asynchronous::CapturedInputPart;
mod chunks;
mod generations;
mod plan;
pub(super) use plan::Plan as InputPlan;
mod values;

#[derive(Default)]
pub(in crate::native::replay) struct Cache {
    chunks: chunks::Chunks,
}

impl Executor {
    /// Bytes and physical lifetime only. The caller separately proves this
    /// operation may replace its guest binding with the selected CPU source.
    pub(super) fn immutable_input_binding(
        &mut self,
        part: &CapturedInputPart,
        transients: &mut Vec<u64>,
    ) -> Result<Option<(u64, u64, u64)>, Error> {
        let size = part
            .output
            .end
            .checked_sub(part.output.start)
            .ok_or(Error::Argument)?;
        let end = part
            .offset
            .checked_add(usize::try_from(size).map_err(|_| Error::Argument)?)
            .ok_or(Error::Argument)?;
        if size == 0 || part.offset / chunks::CHUNK != (end - 1) / chunks::CHUNK {
            return Ok(None);
        }
        // Bind one bounded immutable owner, not every unrelated byte in the
        // surrounding transfer chunk. Preserve the original fallback when a
        // binding crosses the smaller aligned window.
        let chunk = if part.offset / chunks::BINDING_CHUNK == (end - 1) / chunks::BINDING_CHUNK {
            chunks::BINDING_CHUNK
        } else {
            chunks::CHUNK
        };
        let mut chunks = self.immutable_source_window(
            &part.bytes,
            part.offset,
            usize::try_from(size).map_err(|_| Error::Argument)?,
            chunk,
            transients,
        )?;
        let Some((0, buffer, offset, bytes)) = chunks.next() else {
            return Err(Error::Argument);
        };
        if bytes != size || chunks.next().is_some() {
            return Err(Error::Argument);
        }
        Ok(Some((buffer, offset, bytes)))
    }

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
