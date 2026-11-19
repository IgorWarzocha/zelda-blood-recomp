//! CPU transfer sources retain the generation published with their queue job.
use super::*;
use crate::native::DeviceSession;
use crate::native::replay::Range;

#[derive(Clone, Default)]
pub(in crate::native::asynchronous) struct TransferInputs {
    strides: [u64; 2],
}

impl TransferInputs {
    pub(super) fn set_stride(&mut self, index: usize, stride: u64) {
        self.strides[index] = stride;
    }
    pub(super) fn copy_buffer_to_texture(
        &mut self,
        runtime: &DeviceSession,
        copy: &crate::record::CopyBufferToTexture,
        ranges: &mut Vec<Range>,
    ) -> Result<(), Error> {
        let source_ranges = runtime.texture_copy_buffer_ranges(
            copy.texture.value(), copy.view, copy.region, copy.source.value(),
            self.strides[0], self.strides[1],
        ).map_err(|error| error.context(format!(
            "queued buffer-to-image source texture={} source={:#x} region={:?} view={:?} strides={:?}",
            copy.texture.value(), copy.source.value(), copy.region, copy.view, self.strides,
        )))?;
        for (address, size) in source_ranges {
            ranges.push(Range { address, size });
        }
        Ok(())
    }
}
