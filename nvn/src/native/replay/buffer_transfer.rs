//! Ordinary buffer transfers stay in VRAM and in recorder order. Canonical
//! copies are a release/CPU-consumer effect, never the transfer implementation.
use super::{Error, Executor, Range, Runtime};
use crate::record::Body;

impl Executor {
    pub(super) fn buffer_transfer_command(
        &mut self,
        runtime: &Runtime,
        command: &Body,
    ) -> Result<bool, Error> {
        match command {
            Body::CopyB2B(copy) => {
                self.copy_gpu_buffer(runtime, copy.src.value(), copy.dst.value(), copy.size)?
            }
            Body::ClearBuf(clear) => {
                if clear.address.value() % 4 != 0 || clear.size % 4 != 0 {
                    return Err(Error::Argument);
                }
                let plans = self.buffer_destinations(runtime, clear.address.value(), clear.size)?;
                for &(id, offset, size) in &plans {
                    self.gpu
                        .fill_buffer(id, offset, size, clear.value)
                        .map_err(Error::Renderer)?;
                }
                self.record_buffer_writes(runtime, &plans)?;
                self.remember_pointer_fill(runtime, &plans, clear.value)?;
            }
            Body::UpdateUb(update) => {
                let plans = self.buffer_destinations(
                    runtime,
                    update.dst.value(),
                    update.data.len() as u64,
                )?;
                let mut at = 0usize;
                for &(id, offset, size) in &plans {
                    let end = at
                        .checked_add(usize::try_from(size).map_err(|_| Error::Argument)?)
                        .ok_or(Error::Argument)?;
                    self.gpu
                        .update_buffer(id, offset, &update.data[at..end])
                        .map_err(Error::Renderer)?;
                    at = end;
                }
                self.record_buffer_writes(runtime, &plans)?;
                self.remember_pointer_update(runtime, &plans, &update.data)?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn buffer_destinations(
        &mut self,
        runtime: &Runtime,
        address: u64,
        size: u64,
    ) -> Result<Vec<(u64, u64, u64)>, Error> {
        if size == 0 {
            return Ok(Vec::new());
        }
        let spans = runtime.gpu_spans(address, size)?;
        runtime.pending_gpu_spans(&spans)?;
        let mut plans = Vec::new();
        let mut at = address;
        for span in spans {
            plans.push(self.range(
                runtime,
                Range {
                    address: at,
                    size: span.size,
                },
            )?);
            at = at.checked_add(span.size).ok_or(Error::Argument)?;
        }
        Ok(plans)
    }

    fn copy_gpu_buffer(
        &mut self,
        runtime: &Runtime,
        source: u64,
        destination: u64,
        size: u64,
    ) -> Result<(), Error> {
        if size == 0 {
            return Ok(());
        }
        let sources = runtime.gpu_spans(source, size)?;
        let destinations = runtime.gpu_spans(destination, size)?;
        runtime.pending_gpu_spans(&destinations)?;
        let overlaps = sources.iter().any(|a| {
            destinations.iter().any(|b| {
                (a.serial == b.serial
                    && a.offset < b.offset.saturating_add(b.size)
                    && b.offset < a.offset.saturating_add(a.size))
                    || a.cpu_address.zip(b.cpu_address).is_some_and(|(a0, b0)| {
                        a0 < b0.saturating_add(b.size) && b0 < a0.saturating_add(a.size)
                    })
            })
        });
        // Resolve and validate every piece before recording the semantic copy.
        // A dependency at an unmapped/aliased suffix must not replay a prefix.
        let mut plans = Vec::new();
        let mut at = 0u64;
        while at < size {
            let s = runtime.gpu_contiguous(source + at)?;
            let d = runtime.gpu_contiguous(destination + at)?;
            let length = (size - at).min(s.size).min(d.size);
            if length == 0 {
                return Err(Error::Argument);
            }
            let s = self.range(
                runtime,
                Range {
                    address: source + at,
                    size: length,
                },
            )?;
            let d = self.range(
                runtime,
                Range {
                    address: destination + at,
                    size: length,
                },
            )?;
            plans.push((s, d, at));
            at += length;
        }
        let proven = self.pointer_copy_proofs(runtime, &plans)?;
        if overlaps {
            // Existing CPU snapshot semantics were memmove-like even across
            // mapping pieces. Preserve them with one whole GPU scratch owner.
            let scratch = self.id()?;
            self.gpu
                .create_buffer(scratch, size)
                .map_err(Error::Renderer)?;
            for &(s, _, at) in &plans {
                self.gpu
                    .copy_buffer(s.0, s.1, scratch, at, s.2)
                    .map_err(Error::Renderer)?;
            }
            for &(_, d, at) in &plans {
                self.gpu
                    .copy_buffer(scratch, at, d.0, d.1, d.2)
                    .map_err(Error::Renderer)?;
            }
            self.gpu.destroy_buffer(scratch).map_err(Error::Renderer)?;
        } else {
            for &(s, d, _) in &plans {
                self.gpu
                    .copy_buffer(s.0, s.1, d.0, d.1, s.2)
                    .map_err(Error::Renderer)?;
            }
        }
        let written: Vec<_> = plans
            .into_iter()
            .map(|(_, destination, _)| destination)
            .collect();
        self.record_buffer_writes(runtime, &written)?;
        self.remember_pointer_copies(runtime, proven)
    }
}
