//! One GPU-ordered canonical publication stream for every resource producer.
use super::{Error, audit::Audit, pools, textures};
use crate::native::DeviceSession;
use crate::native::virtual_pool::Span;

enum Producer<B, I> {
    Buffer(B),
    Image(I),
}

type Recording = Producer<pools::RecordedBufferWriteback, textures::RecordedImageWriteback>;
type Submitted = Producer<pools::BufferWriteback, textures::ImageWriteback>;

#[derive(Default)]
pub(super) struct Recorded {
    entries: Vec<Recording>,
}

pub(in crate::native) struct Publication {
    recorded: vk::Recorded,
    producer: Submitted,
    spans: Vec<Span>,
}

impl Recording {
    fn spans(&self) -> Result<Vec<Span>, Error> {
        match self {
            Self::Buffer(write) => write.publication_spans(),
            Self::Image(write) => Ok(write.publication_spans().to_vec()),
        }
    }

    fn recorded(&self) -> vk::Recorded {
        match self {
            Self::Buffer(write) => write.recorded(),
            Self::Image(write) => write.recorded(),
        }
    }

    fn retained_bytes(&self) -> u64 {
        match self {
            Self::Buffer(write) => write.bytes,
            Self::Image(write) => write.retained_bytes(),
        }
    }
}

impl Recorded {
    pub(super) fn image_spans(&self) -> Result<Vec<Span>, Error> {
        let mut spans = Vec::new();
        for entry in &self.entries {
            if matches!(entry, Producer::Image(_)) {
                spans.extend(entry.spans()?);
            }
        }
        Ok(spans)
    }

    pub(super) fn spans(&self) -> Result<Vec<Span>, Error> {
        let mut spans = Vec::new();
        for entry in &self.entries {
            spans.extend(entry.spans()?);
        }
        Ok(spans)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(super) fn has_buffers(&self) -> bool {
        self.entries
            .iter()
            .any(|entry| matches!(entry, Producer::Buffer(_)))
    }

    pub(super) fn retained_bytes(&self) -> u64 {
        self.entries
            .iter()
            .map(Recording::retained_bytes)
            .fold(0, u64::saturating_add)
    }

    pub(super) fn buffer(&mut self, write: pools::RecordedBufferWriteback) -> Result<(), Error> {
        self.push(Producer::Buffer(write))
    }

    pub(super) fn image(&mut self, write: textures::RecordedImageWriteback) -> Result<(), Error> {
        self.push(Producer::Image(write))
    }

    fn push(&mut self, write: Recording) -> Result<(), Error> {
        self.entries.push(write);
        // A helper can return several snapshots after a nested consumer has
        // recorded another kind. Use their actual GPU positions, not return order.
        let mut at = self.entries.len() - 1;
        while at > 0 {
            let before = self.entries[at - 1].recorded();
            let next = self.entries[at].recorded();
            if next.covers(before) {
                break;
            }
            if !before.covers(next) {
                return Err(
                    Error::Argument.context("canonical publications have incomparable GPU owners")
                );
            }
            self.entries.swap(at - 1, at);
            at -= 1;
        }
        Ok(())
    }

    pub(super) fn bind(self, batch: vk::SubmittedBatch) -> Result<Vec<Publication>, Error> {
        self.entries
            .into_iter()
            .map(|write| {
                let recorded = write.recorded();
                let spans = write.spans()?;
                let producer = match write {
                    Producer::Buffer(write) => Producer::Buffer(write.bind(batch)?),
                    Producer::Image(write) => Producer::Image(write.bind(batch)?),
                };
                Ok(Publication {
                    recorded,
                    producer,
                    spans,
                })
            })
            .collect()
    }
}

impl Publication {
    pub(in crate::native) fn retained_bytes(&self) -> u64 {
        let bytes = match &self.producer {
            Producer::Buffer(write) => write.retained_bytes(),
            Producer::Image(write) => write.retained_bytes(),
        };
        bytes.saturating_add((self.spans.capacity() * std::mem::size_of::<Span>()) as u64)
    }

    pub(in crate::native) fn is_buffer(&self) -> bool {
        matches!(self.producer, Producer::Buffer(_))
    }

    pub(in crate::native) fn spans(&self) -> &[Span] {
        &self.spans
    }

    fn submitted(&self) -> vk::Submitted {
        match &self.producer {
            Producer::Buffer(write) => write.submitted(),
            Producer::Image(write) => write.submitted(),
        }
    }
}

pub(super) fn append(
    target: &mut Vec<Publication>,
    incoming: Vec<Publication>,
) -> Result<(), Error> {
    target.extend(incoming);
    validate_order(target)
}

fn validate_order(writes: &[Publication]) -> Result<(), Error> {
    if writes
        .windows(2)
        .any(|pair| !pair[1].recorded.covers(pair[0].recorded))
    {
        return Err(
            Error::Argument.context("canonical publication predecessor is not in GPU order")
        );
    }
    Ok(())
}

pub(in crate::native) fn apply_prefix(
    writes: &[Publication],
    runtime: &DeviceSession,
    completed: &vk::Completed,
) -> Result<(), Error> {
    apply(writes, runtime, completed, None)
}

pub(super) fn apply_audited_prefix(
    writes: &[Publication],
    runtime: &DeviceSession,
    completed: &vk::Completed,
    audit: &mut Audit,
) -> Result<(), Error> {
    apply(writes, runtime, completed, Some(audit))
}

fn apply(
    writes: &[Publication],
    runtime: &DeviceSession,
    completed: &vk::Completed,
    mut audit: Option<&mut Audit>,
) -> Result<(), Error> {
    validate_order(writes)?;
    if writes
        .iter()
        .any(|write| !completed.covers(write.submitted()))
    {
        return Err(Error::Renderer(vk::Error::Phase));
    }
    let mut at = 0;
    while at < writes.len() {
        match &writes[at].producer {
            Producer::Image(write) => {
                write.apply_audited(runtime, completed, audit.as_deref_mut())?;
                at += 1;
            }
            Producer::Buffer(_) => {
                let mut run = Vec::new();
                while let Some(Publication {
                    producer: Producer::Buffer(write),
                    ..
                }) = writes.get(at)
                {
                    run.push(write);
                    at += 1;
                }
                pools::BufferWriteback::apply_completed_prefix(&run, runtime, completed)?;
            }
        }
    }
    Ok(())
}
