//! Fixed-function reads own queue-time CPU inputs just like shader buffers.
use super::*;
use crate::native::replay::Range;

#[derive(Clone, Default)]
pub(in crate::native::asynchronous) struct VertexInputs {
    attributes: [u32; 16],
    buffers: [Range; 16],
}

fn slots(first: i32, count: i32) -> Result<std::ops::Range<usize>, Error> {
    let first = usize::try_from(first).map_err(|_| Error::Argument)?;
    let end = first
        .checked_add(usize::try_from(count).map_err(|_| Error::Argument)?)
        .filter(|&end| end <= 16)
        .ok_or(Error::Argument)?;
    Ok(first..end)
}

fn index_stride(kind: i32) -> Result<u64, Error> {
    match kind {
        0 => Ok(1),
        1 => Ok(2),
        2 => Ok(4),
        _ => Err(Error::Argument),
    }
}

impl VertexInputs {
    pub(super) fn record(
        &mut self,
        runtime: &Runtime,
        command: &Body,
        ranges: &mut Vec<Range>,
    ) -> Result<(), Error> {
        match command {
            Body::BindVattr(bind) => {
                let selected = slots(bind.first, bind.count)?;
                self.attributes.fill(0);
                self.attributes[selected.clone()].copy_from_slice(&bind.state[..selected.len()]);
                return Ok(());
            }
            Body::BindVbuf(bind) => {
                let selected = slots(bind.first, bind.count)?;
                for (slot, binding) in selected.zip(&bind.ranges) {
                    self.buffers[slot] = Range {
                        address: binding.address.value(),
                        size: binding.size,
                    };
                }
                return Ok(());
            }
            Body::Draw(draw) if draw.count > 0 => {}
            Body::DrawIdx(draw) if draw.count > 0 => {
                ranges.push(Range {
                    address: draw.index_buffer.value(),
                    size: u64::try_from(draw.count)
                        .map_err(|_| Error::Argument)?
                        .checked_mul(index_stride(draw.index_type)?)
                        .ok_or(Error::Argument)?,
                });
            }
            Body::DrawIdxInd(draw) => {
                index_stride(draw.index_type)?;
                // Counts stay GPU-owned. Capture the same mapped tail which
                // the native indirect index binding can actually consume.
                let span = runtime.gpu_contiguous(draw.index_buffer.value())?;
                ranges.push(Range {
                    address: draw.index_buffer.value(),
                    size: span.size,
                });
            }
            _ => return Ok(()),
        }
        // Attribute declarations may exceed the active shader's use mask.
        // Missing captures remain deferred alternatives, checked only if the
        // real translated vertex input uses that stream. Never read indices
        // on the CPU to guess a smaller vertex extent.
        let mut streams = 0u16;
        for attribute in self.attributes {
            if attribute & 255 == 0 {
                continue;
            }
            let stream = (attribute >> 27) as usize;
            let range = *self.buffers.get(stream).ok_or(Error::Argument)?;
            if streams & (1 << stream) == 0 && range.address != 0 && range.size != 0 {
                ranges.push(range);
            }
            streams |= 1 << stream;
        }
        Ok(())
    }
}
