//! Recorded staging snapshots become canonical only with physical proof.
use super::{Error, Runtime, shadow::Shadow};
use std::sync::Arc;

pub(in crate::native::replay) struct Destination {
    pub shadow: Arc<Shadow>,
    pub writer: u64,
}

pub(in crate::native) struct Writeback<T> {
    pub(in crate::native::replay) ticket: T,
    pub(in crate::native::replay) destinations: Vec<Destination>,
    pub(in crate::native::replay) bytes: u64,
}
pub(in crate::native) type RecordedBufferWriteback = Writeback<vk::RecordedBufferReadback>;
pub(in crate::native) type BufferWriteback = Writeback<vk::BufferReadbackTicket>;

impl RecordedBufferWriteback {
    pub(in crate::native::replay) fn bind(
        self,
        batch: vk::SubmittedBatch,
    ) -> Result<BufferWriteback, Error> {
        Ok(Writeback {
            ticket: batch
                .bind_buffer_readback(self.ticket)
                .map_err(Error::Renderer)?,
            destinations: self.destinations,
            bytes: self.bytes,
        })
    }
}
impl BufferWriteback {
    pub(in crate::native) fn retained_bytes(&self) -> u64 {
        self.bytes
    }
    pub(in crate::native) fn apply(
        &self,
        runtime: &Runtime,
        completed: &vk::Completed,
    ) -> Result<(), Error> {
        self.ticket
            .with_ranges(completed, |snapshots| {
                if snapshots.len() != self.destinations.len() {
                    return Err(Error::Argument);
                }
                for (destination, bytes) in self.destinations.iter().zip(snapshots) {
                    destination
                        .shadow
                        .apply(runtime, destination.writer, bytes)?;
                }
                Ok(())
            })
            .map_err(Error::Renderer)?
    }
}
