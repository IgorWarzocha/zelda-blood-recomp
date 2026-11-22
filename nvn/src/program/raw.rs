//! Byte value producers from the exact sealed Vulkan operation. Unknown
//! stores deliberately have no value receipt.
use super::Program;
use crate::{allocation::Span, commands::Op, upload_arena::UploadWitness};
use std::ops::Range;

pub enum RawProducer {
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
            Self::Fill { dst, .. } | Self::Copy { dst, .. } => dst,
        }
    }
}

impl Program {
    pub fn raw_producer(&self, index: usize) -> Option<RawProducer> {
        let range = |span: &Span| {
            let lo = span.buffer.address + span.offset;
            lo..lo + span.len
        };
        match self.0.source.ops.get(index)? {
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
