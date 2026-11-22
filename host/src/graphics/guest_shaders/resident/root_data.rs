//! Pack admitted constants and affine address windows into one private
//! lease. No guest address, descriptor or resource is looked up here.
use super::*;
use crate::graphics::guest_shaders::banks::{Payload, program::PacketPlan};
use std::sync::OnceLock;

pub(super) type Spans = Arc<OnceLock<Arc<[n::MemorySpan]>>>;

pub(super) struct Roots {
    state: n::RootState,
    banks: Vec<(usize, Payload)>,
    windows: Vec<ResolvedWindow>,
    hints: Vec<Option<u64>>,
    plan: Option<PacketPlan>,
}

impl Roots {
    pub(super) fn new(
        state: n::RootState,
        banks: Vec<(usize, Payload)>,
        windows: Vec<ResolvedWindow>,
        hints: Vec<Option<u64>>,
        plan: Option<PacketPlan>,
    ) -> Self {
        Self {
            state,
            banks,
            windows,
            hints,
            plan,
        }
    }

    pub(super) fn window_count(&self) -> usize {
        self.windows.len()
    }

    pub(super) fn capacity(&self) -> usize {
        let banks = self.plan.map_or_else(
            || {
                self.banks
                    .iter()
                    .fold(n::ROOT_WORDS * 4, |end, (_, bytes)| {
                        end.next_multiple_of(16) + bytes.len()
                    })
            },
            |plan| plan.inline_end,
        );
        // At most two boundaries per independent affine window.
        banks.next_multiple_of(16)
            + (self.windows.len() * 2 + self.hints.len()) * n::MEMORY_SPAN_WORDS * 4
    }

    pub(super) fn write(
        mut self,
        address: u64,
        bytes: &mut [u8],
    ) -> Result<(n::RootState, Arc<[n::MemorySpan]>), nvn::Error> {
        let mut end = n::ROOT_WORDS * 4;
        for (slot, bank) in self.banks {
            let at = self.plan.map_or_else(
                || end.next_multiple_of(16),
                |plan| usize::from(plan.inline_at[slot]),
            );
            end = at + bank.len();
            bank.write_zeroed(bytes.get_mut(at..end).ok_or_else(exceeded)?);
            self.state.constants[slot] = n::ConstantBank {
                address: address + at as u64,
                bytes: u32::try_from(bank.len())
                    .map_err(|_| nvn::Error::Invalid("shader bank size"))?,
                flags: n::ACCESS_READ,
            };
        }
        let mut append = |rows: &[n::MemorySpan]| -> Result<u64, nvn::Error> {
            let at = end.next_multiple_of(16);
            end = at + rows.len() * n::MEMORY_SPAN_WORDS * 4;
            let out = bytes.get_mut(at..end).ok_or_else(exceeded)?;
            for (dst, word) in out
                .chunks_exact_mut(4)
                .zip(rows.iter().copied().flat_map(n::MemorySpan::words))
            {
                dst.copy_from_slice(&word.to_le_bytes());
            }
            Ok(address + at as u64)
        };
        let spans: Arc<[n::MemorySpan]> = roots::disjoint(&self.windows).into();
        if !spans.is_empty() {
            self.state.memory_address = append(&spans)?;
            self.state.memory_count = spans.len() as u32;
        }
        let hints = roots::hint_spans(&self.hints, &spans);
        if !hints.is_empty() {
            self.state.hint_address = append(&hints)?;
            self.state.hint_count = hints.len() as u32;
        }
        for (dst, word) in bytes.chunks_exact_mut(4).zip(self.state.words()) {
            dst.copy_from_slice(&word.to_le_bytes());
        }
        Ok((self.state, spans))
    }
}

fn exceeded() -> nvn::Error {
    nvn::Error::Invalid("retained shader data exceeded its address plan")
}
