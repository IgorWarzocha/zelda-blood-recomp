//! Immutable staging snapshots publish only with physical proof.
use super::{Error, Runtime, shadow::Shadow};
use std::sync::Arc;
mod batch;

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
    pub(in crate::native::replay) fn recorded(&self) -> vk::Recorded {
        self.ticket.recorded()
    }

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
    pub(in crate::native::replay) fn submitted(&self) -> vk::Submitted {
        self.ticket.submitted()
    }
}

impl<T> Writeback<T> {
    pub(in crate::native::replay) fn publication_spans(
        &self,
    ) -> Result<Vec<crate::native::virtual_pool::Span>, Error> {
        self.destinations
            .iter()
            .map(|destination| destination.shadow.publication_span(destination.writer))
            .collect()
    }

    pub(in crate::native) fn retained_bytes(&self) -> u64 {
        self.bytes
    }
}
