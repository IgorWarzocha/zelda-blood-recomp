//! Byte value producers from the exact sealed Vulkan operation. Unknown
//! stores deliberately have no value receipt.
use super::Program;
use crate::{allocation::Span, commands::Op, upload_arena::UploadWitness};
use std::ops::Range;

pub enum RawProducer {
    Event {
        dst: Range<u64>,
        add: bool,
        value: u32,
    },
    Fill {
        dst: Range<u64>,
        word: u32,
    },
    Copy {
        dst: Range<u64>,
        src: Range<u64>,
        upload: Option<UploadWitness>,
    },
}

impl RawProducer {
    pub fn destination(&self) -> &Range<u64> {
        match self {
            Self::Fill { dst, .. } | Self::Copy { dst, .. } | Self::Event { dst, .. } => dst,
        }
    }
}

impl Program {
    /// Event signals originate in a dedicated one-op source. Its linked
    /// aliases precede the signal; unrelated sources cannot fuse into it.
    pub(crate) fn event_signal_address(&self) -> Option<u64> {
        if self.0.source.ops.len() != 1 || !self.0.tail.is_empty() || self.0.gate.is_some() {
            return None;
        }
        let Op::EventSignal(signal) = self.0.source.ops.first()? else {
            return None;
        };
        Some(signal.destination.buffer.address + signal.destination.offset)
    }

    pub fn raw_producer(&self, index: usize) -> Option<RawProducer> {
        let range = |span: &Span| {
            let lo = span.buffer.address + span.offset;
            lo..lo + span.len
        };
        let op = self.0.source.ops.get(index)?;
        if self.0.gate.is_some() && crate::predicate::transfer::is_action(op) {
            // A skipped write preserves its old bytes. Publication must
            // invalidate known values, never claim the prospective copy/fill
            // result without observing the original device condition.
            return None;
        }
        match op {
            Op::EventSignal(signal) => Some(RawProducer::Event {
                dst: range(&signal.destination),
                add: signal.add,
                value: signal.value,
            }),
            Op::Fill { dst, word } => Some(RawProducer::Fill {
                dst: range(dst),
                word: *word,
            }),
            Op::Copy { src, dst, .. } => Some(RawProducer::Copy {
                dst: range(dst),
                src: range(src),
                upload: UploadWitness::transfer(src),
            }),
            _ => None,
        }
    }
}
