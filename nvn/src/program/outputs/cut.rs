//! First physical consumer of deferred report bytes. Count only cuts which
//! actually close rendering; general operation tracing is not needed.
use crate::{allocation::Span, commands::Op, hazards::Ranges};
use ash::vk;
use platform::fast_hash::FastHashMap;

#[derive(Clone, Copy)]
pub(in crate::program) enum Cause {
    Compare,
    Gate,
    Draw,
    Dispatch,
    Transfer,
    AliasOrOpaque,
    Observation,
    Barrier,
    Finish,
}

pub(in crate::program) const FUSED_COMPARE: usize = 5 + Cause::Finish as usize + 1;
pub(in crate::program) const WORK: usize = FUSED_COMPARE + 1;
pub(in crate::program) type Work = [u64; WORK];

pub(in crate::program) fn flush(work: &mut Work, cause: Cause, rendering: bool) {
    work[3] += 1;
    if rendering {
        work[5 + cause as usize] += 1;
    }
}

/// Same physical buffer and exact range, including aliases to the same
/// allocation. Image representation transitions retain their own ordered cut.
#[derive(Default)]
pub(in crate::program) struct Writes(FastHashMap<vk::Buffer, Ranges>);

impl Writes {
    pub fn record(&mut self, op: &Op) {
        super::buffers::visit(op, |span, scope| {
            if scope.write {
                self.0
                    .entry(span.buffer.handle)
                    .or_default()
                    .insert(span.offset, span.offset + span.len);
            }
        });
    }

    pub fn overlaps(&self, span: &Span) -> bool {
        self.0
            .get(&span.buffer.handle)
            .is_some_and(|ranges| ranges.overlaps(span.offset, span.offset + span.len))
    }

    pub fn touches(&self, op: &Op) -> bool {
        if self.0.is_empty() {
            return false;
        }
        let mut overlap = false;
        super::buffers::visit(op, |span, _| overlap |= self.overlaps(span));
        overlap
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}
