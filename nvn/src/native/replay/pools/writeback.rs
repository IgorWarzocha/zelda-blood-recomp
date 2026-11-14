//! Staging snapshots or already-canonical writes publish only with physical proof.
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
pub(in crate::native) enum RecordedTicket {
    Snapshot(vk::RecordedBufferReadback),
    Canonical(vk::Recorded),
}
pub(in crate::native) enum SubmittedTicket {
    Snapshot(vk::BufferReadbackTicket),
    Canonical(vk::Submitted),
}
pub(in crate::native) type RecordedBufferWriteback = Writeback<RecordedTicket>;
pub(in crate::native) type BufferWriteback = Writeback<SubmittedTicket>;

impl RecordedBufferWriteback {
    pub(in crate::native::replay) fn recorded(&self) -> vk::Recorded {
        match &self.ticket {
            RecordedTicket::Snapshot(ticket) => ticket.recorded(),
            RecordedTicket::Canonical(recorded) => *recorded,
        }
    }

    pub(in crate::native::replay) fn bind(
        self,
        batch: vk::SubmittedBatch,
    ) -> Result<BufferWriteback, Error> {
        Ok(Writeback {
            ticket: match self.ticket {
                RecordedTicket::Snapshot(ticket) => SubmittedTicket::Snapshot(
                    batch
                        .bind_buffer_readback(ticket)
                        .map_err(Error::Renderer)?,
                ),
                RecordedTicket::Canonical(recorded) => {
                    if !batch.covers(recorded) {
                        return Err(Error::Renderer(vk::Error::Phase));
                    }
                    SubmittedTicket::Canonical(batch.submitted())
                }
            },
            destinations: self.destinations,
            bytes: self.bytes,
        })
    }
}
impl BufferWriteback {
    pub(in crate::native::replay) fn submitted(&self) -> vk::Submitted {
        match &self.ticket {
            SubmittedTicket::Snapshot(ticket) => ticket.submitted(),
            SubmittedTicket::Canonical(submitted) => *submitted,
        }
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
