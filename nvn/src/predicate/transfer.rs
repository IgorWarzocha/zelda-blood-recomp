//! Exact buffer actions implemented by a conditional compute dispatch.
//! Vulkan copy/fill commands themselves ignore conditional rendering.
use super::{Gate, Span};
use crate::commands::{CopyOrigin, Op};
use ash::vk;

const COPY: u32 = 16;
const FILL: u32 = 32;
const LANES: u32 = 32;

/// DrawOperand is a private preparation copy qualified by its sole consuming
/// indirect draw. It remains unconditional, including in retained tapes.
pub(crate) fn is_action(op: &Op) -> bool {
    match op {
        Op::Copy { origin, .. } => !matches!(origin, CopyOrigin::DrawOperand),
        Op::Fill { .. } => true,
        _ => false,
    }
}

/// Retain exact 32-bit accesses. No widened loads, read/modify/write edges or
/// new alignment requirements are imposed on bodies left to the CPU path.
pub(crate) fn supported(op: &Op) -> bool {
    match op {
        Op::Copy { src, dst, .. } if is_action(op) => {
            word_span(src) && word_span(dst) && src.len == dst.len && !src.overlaps(dst)
        }
        Op::Fill { dst, .. } => word_span(dst),
        _ => false,
    }
}

fn word_span(span: &Span) -> bool {
    span.len != 0 && span.len % 4 == 0 && (span.buffer.address + span.offset) % 4 == 0
}

impl Gate {
    /// Admission has already qualified these immutable spans. Every invocation
    /// keeps their original owners and the private verdict alive through issue.
    pub(crate) fn transfer(&self, cmd: vk::CommandBuffer, op: &Op) -> bool {
        let (source, dst, mode) = match op {
            Op::Copy { src, dst, .. } if is_action(op) => {
                (src.buffer.address + src.offset, dst, COPY)
            }
            Op::Fill { dst, word } => (u64::from(*word), dst, FILL),
            _ => return false,
        };
        debug_assert!(supported(op));
        let groups =
            self.engine.ctx.caps.limits.max_compute_work_group_count[0].min(u32::MAX / LANES);
        let max_words = u64::from(groups) * u64::from(LANES);
        let mut offset = 0;
        while offset < dst.len {
            let words = ((dst.len - offset) / 4).min(max_words);
            let source = if mode == COPY {
                source + offset
            } else {
                source
            };
            self.engine.bind(
                cmd,
                [source, words, dst.buffer.address + dst.offset + offset],
                mode,
            );
            self.execute(cmd, || unsafe {
                self.engine
                    .ctx
                    .vk
                    .cmd_dispatch(cmd, (words as u32).div_ceil(LANES), 1, 1);
            });
            offset += words * 4;
        }
        true
    }
}
