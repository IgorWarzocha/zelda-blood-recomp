//! Indirect parameter bytes have the same queue-time lifetime as vertex data.
use super::*;
use crate::native::replay::Range;

pub(super) fn capture(command: &Body, ranges: &mut Vec<Range>) -> Result<(), Error> {
    match command {
        Body::DispatchInd(draw) => ranges.push(Range {
            address: draw.indirect.value(),
            size: 12,
        }),
        Body::DrawIdxInd(draw) => ranges.push(Range {
            address: draw.indirect.value(),
            size: 20,
        }),
        Body::DrawMeshInd(draw) if draw.max_draws > 0 => {
            let bytes = if draw.is_3d { 12u64 } else { 16 };
            let stride = if draw.stride <= 0 {
                bytes
            } else {
                draw.stride as u64
            };
            if stride < bytes || stride % 4 != 0 {
                return Err(Error::Argument);
            }
            // Preserve exact record witnesses. A missing unused tail must not
            // erase valid earlier captures or be accepted after later remapping.
            for index in 0..draw.max_draws as u64 {
                let address = draw
                    .address
                    .value()
                    .checked_add(index.checked_mul(stride).ok_or(Error::Argument)?)
                    .ok_or(Error::Argument)?;
                ranges.push(Range {
                    address,
                    size: bytes,
                });
            }
            if draw.has_count {
                ranges.push(Range {
                    address: draw.count_address.value(),
                    size: 4,
                });
            }
        }
        _ => (),
    }
    Ok(())
}
