//! Fixed-function reads own queue-time CPU inputs just like shader buffers.
use super::*;
use crate::native::replay::Range;

#[derive(Clone)]
pub(in crate::native::asynchronous) struct VertexInputs {
    streams: Option<u16>,
    buffers: [Range; 16],
}
impl Default for VertexInputs {
    fn default() -> Self {
        Self {
            streams: Some(0),
            buffers: [Default::default(); 16],
        }
    }
}

impl VertexInputs {
    pub(super) fn attributes(&mut self, streams: Option<u16>) {
        // Invalid stream selection belongs to the first actual fetch, not bind.
        self.streams = streams;
    }
    pub(super) fn buffers(
        &mut self,
        selected: std::ops::Range<usize>,
        values: &[crate::record::BufferRange; 16],
    ) {
        for (slot, binding) in selected.zip(values) {
            self.buffers[slot] = Range {
                address: binding.address.value(),
                size: binding.size,
            };
        }
    }
    pub(super) fn capture(&self, ranges: &mut Vec<Range>) -> Result<(), Error> {
        // Attribute declarations may exceed the active shader's use mask.
        // Missing captures remain deferred alternatives, checked only if the
        // real translated vertex input uses that stream. Never read indices
        // on the CPU to guess a smaller vertex extent.
        let mut streams = self.streams.ok_or(Error::Argument)?;
        while streams != 0 {
            let stream = streams.trailing_zeros() as usize;
            let range = self.buffers[stream];
            if range.address != 0 {
                ranges.push(range);
            }
            streams &= streams - 1;
        }
        Ok(())
    }
}
