//! Scalar metadata comes only from complete, CPU-authoritative queued coverage.
use super::*;
use crate::native::DeviceSession;

impl plan::Plan {
    pub(in crate::native::replay) fn cpu_bytes<const N: usize>(
        &self,
        size: u64,
    ) -> Result<Option<[u8; N]>, Error> {
        if N == 0 || size != N as u64 {
            return Err(Error::Argument);
        }
        let mut bytes = [0; N];
        let mut copied = 0;
        for part in &self.copies {
            // Completed native payloads can seed an ordered GPU read, but are
            // not queue-time CPU authority for handles or scalar evaluation.
            if part.completed_gpu {
                return Ok(None);
            }
            if part.output.start != copied as u64 {
                return Ok(None);
            }
            let end = usize::try_from(part.output.end).map_err(|_| Error::Argument)?;
            if end > N || end < copied {
                return Err(Error::Argument);
            }
            let source_end = part
                .offset
                .checked_add(end - copied)
                .ok_or(Error::Argument)?;
            bytes[copied..end].copy_from_slice(
                part.bytes
                    .get(part.offset..source_end)
                    .ok_or(Error::Argument)?,
            );
            copied = end;
        }
        Ok((copied == N).then_some(bytes))
    }
}

impl Executor {
    pub(in crate::native::replay) fn queued_cpu_bytes<const N: usize>(
        &self,
        runtime: &DeviceSession,
        range: Range,
    ) -> Result<Option<[u8; N]>, Error> {
        if N == 0 || range.size != N as u64 {
            return Err(Error::Argument);
        }
        self.queued_input_plan(runtime, range)?
            .cpu_bytes(range.size)
    }
}
