//! CPU transfer sources retain the generation published with their queue job.
use super::*;
use crate::native::replay::Range;

#[derive(Clone, Default)]
pub(in crate::native::asynchronous) struct TransferInputs {
    strides: [u64; 2],
}

impl TransferInputs {
    pub(super) fn record(
        &mut self,
        runtime: &Runtime,
        command: &Body,
        ranges: &mut Vec<Range>,
    ) -> Result<(), Error> {
        match command {
            Body::CopyStride(stride) => {
                let invalid = || Error::Argument.context(format!(
                    "queued transfer stride image={} stride={}; expected image 0..2 and nonnegative stride",
                    stride.image, stride.stride,
                ));
                *self
                    .strides
                    .get_mut(stride.image as usize)
                    .ok_or_else(invalid)? =
                    u64::try_from(stride.stride).map_err(|_| invalid())?;
            }
            Body::CopyB2T(copy) => {
                for (address, size) in runtime.texture_copy_buffer_ranges(
                    copy.texture.value(),
                    copy.view,
                    copy.region,
                    copy.source.value(),
                    self.strides[0],
                    self.strides[1],
                ).map_err(|error| error.context(format!(
                    "queued buffer-to-image source texture={} source={:#x} region={:?} view={:?} strides={:?}",
                    copy.texture.value(), copy.source.value(), copy.region, copy.view, self.strides,
                )))? {
                    ranges.push(Range { address, size });
                }
            }
            _ => (),
        }
        Ok(())
    }
}
