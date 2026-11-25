//! Source-selected comparison snapshots. Normal comparisons own no diagnostic work.
use super::{Comparison, PredicateLineage, PredicateOperand};
use crate::{
    Error,
    allocation::Buffer,
    context::Context,
    hazards::access::{Scope, barrier},
};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};
use std::sync::Arc;
mod readback;
pub(crate) use readback::{Item, Readback};

pub(super) const MAX_SNAPSHOTS: usize = 256;
const BYTES: u64 = 24;
const MAGIC: u32 = 0x5052_4544;

enum Operand {
    Immediate(u64),
    Device {
        buffer: u64,
        offset: u64,
        address: u64,
        bytes: u64,
    },
}

impl std::fmt::Debug for Operand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Immediate(value) => f.debug_tuple("Immediate").field(value).finish(),
            Self::Device {
                buffer,
                offset,
                address,
                bytes,
            } => f
                .debug_struct("Device")
                .field("buffer", buffer)
                .field("offset", offset)
                .field("address", address)
                .field("bytes", bytes)
                .finish(),
        }
    }
}

pub(crate) struct Snapshot {
    buffer: Arc<Buffer>,
    sources: Vec<[u8; 32]>,
    body: u64,
    guest_address: u64,
    not_equal: bool,
    operands: [Operand; 2],
    lineage: PredicateLineage,
}

impl Snapshot {
    pub(super) fn new(
        ctx: &Arc<Context>,
        sources: Vec<[u8; 32]>,
        body: u64,
        guest_address: u64,
        not_equal: bool,
        operands: &[PredicateOperand; 2],
        lineage: PredicateLineage,
    ) -> Result<Self, Error> {
        use ash::vk::Handle;
        Ok(Self {
            buffer: Buffer::new(ctx, BYTES, false)?,
            sources,
            body,
            guest_address,
            not_equal,
            operands: std::array::from_fn(|i| match &operands[i] {
                PredicateOperand::Immediate(value) => Operand::Immediate(*value),
                PredicateOperand::Device(slice) => Operand::Device {
                    buffer: slice.span.buffer.handle.as_raw(),
                    offset: slice.span.offset,
                    address: slice.address(),
                    bytes: slice.size(),
                },
            }),
            lineage,
        })
    }

    pub(super) fn inputs(&self, cmd: vk::CommandBuffer, comparison: &Comparison) {
        let vk = &self.buffer.ctx.vk;
        let prior = Scope::new(P::TRANSFER, A::TRANSFER_READ | A::TRANSFER_WRITE, true);
        let write = Scope::new(P::TRANSFER, A::TRANSFER_WRITE, true);
        let before = [barrier(self.buffer.handle, 0, BYTES, prior, write)];
        unsafe {
            vk.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().buffer_memory_barriers(&before),
            );
            for (i, slice) in comparison.reads.iter().enumerate() {
                let offset = i as u64 * 8;
                match slice {
                    None => {
                        let value = comparison.words[i + 1];
                        vk.cmd_update_buffer(cmd, self.buffer.handle, offset, &value.to_le_bytes());
                    }
                    Some(slice) => {
                        vk.cmd_copy_buffer(
                            cmd,
                            slice.span.buffer.handle,
                            self.buffer.handle,
                            &[vk::BufferCopy {
                                src_offset: slice.span.offset,
                                dst_offset: offset,
                                size: 8,
                            }],
                        );
                    }
                }
            }
            vk.cmd_update_buffer(cmd, self.buffer.handle, 20, &MAGIC.to_le_bytes());
        }
    }

    pub(super) fn result(&self, cmd: vk::CommandBuffer, result: &crate::allocation::Span) {
        unsafe {
            self.buffer.ctx.vk.cmd_copy_buffer(
                cmd,
                result.buffer.handle,
                self.buffer.handle,
                &[vk::BufferCopy {
                    src_offset: result.offset,
                    dst_offset: 16,
                    size: 4,
                }],
            );
        }
    }

    fn report(&self, producer: u64, occurrence: usize, words: [u32; 6]) {
        use std::fmt::Write;
        let keys: Vec<_> = self
            .sources
            .iter()
            .map(|key| {
                let mut hex = String::with_capacity(64);
                for byte in key {
                    write!(hex, "{byte:02x}").expect("string write");
                }
                hex
            })
            .collect();
        let first = u64::from(words[0]) | (u64::from(words[1]) << 32);
        let second = u64::from(words[2]) | (u64::from(words[3]) << 32);
        let expected = u32::from((first != second) == self.not_equal);
        eprintln!(
            "nvn.predicate_snapshot producer={producer} sources={keys:?} body={:x} guest={:x} operands={:x?} not_equal={} first={first:x} second={second:x} result={} expected={expected} valid={} occurrences={occurrence} lineage={:x?}",
            self.body,
            self.guest_address,
            self.operands,
            self.not_equal,
            words[4],
            words[5] == MAGIC,
            self.lineage,
        );
    }
}
