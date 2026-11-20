//! Pack admitted constants and affine address windows into one private
//! lease. No guest address, descriptor or resource is looked up here.
use super::*;
use std::sync::OnceLock;

pub(super) type Spans = Arc<OnceLock<Arc<[n::MemorySpan]>>>;

pub(super) struct Roots {
    state: n::RootState,
    banks: Vec<(usize, Arc<[u8]>)>,
    windows: Vec<ResolvedWindow>,
    hints: Vec<Option<u64>>,
}

impl Roots {
    pub(super) fn new(
        state: n::RootState,
        banks: Vec<(usize, Arc<[u8]>)>,
        windows: Vec<ResolvedWindow>,
        hints: Vec<Option<u64>>,
    ) -> Self {
        Self {
            state,
            banks,
            windows,
            hints,
        }
    }

    pub(super) fn window_count(&self) -> usize {
        self.windows.len()
    }

    pub(super) fn capacity(&self) -> usize {
        let banks = self
            .banks
            .iter()
            .fold(n::ROOT_WORDS * 4, |end, (_, bytes)| {
                end.next_multiple_of(16) + bytes.len()
            });
        // At most two boundaries per independent affine window.
        banks.next_multiple_of(16)
            + (self.windows.len() * 2 + self.hints.len()) * n::MEMORY_SPAN_WORDS * 4
    }

    pub(super) fn pack(
        mut self,
        address: u64,
    ) -> Result<(Vec<u8>, n::RootState, Arc<[n::MemorySpan]>), nvn::Error> {
        let capacity = self.capacity();
        let mut bytes = Vec::with_capacity(capacity);
        bytes.resize(n::ROOT_WORDS * 4, 0);
        let mut append = |payload: &[u8]| {
            let offset = bytes.len().next_multiple_of(16);
            bytes.resize(offset, 0);
            bytes.extend_from_slice(payload);
            address + offset as u64
        };
        for (slot, bank) in self.banks {
            self.state.constants[slot] = n::ConstantBank {
                address: append(&bank),
                bytes: u32::try_from(bank.len())
                    .map_err(|_| nvn::Error::Invalid("shader bank size"))?,
                flags: n::ACCESS_READ,
            };
        }
        let spans: Arc<[n::MemorySpan]> = roots::disjoint(&self.windows).into();
        if !spans.is_empty() {
            self.state.memory_address = append(&roots::span_bytes(&spans));
            self.state.memory_count = spans.len() as u32;
        }
        let hints = roots::hint_spans(&self.hints, &spans);
        if !hints.is_empty() {
            self.state.hint_address = append(&roots::span_bytes(&hints));
            self.state.hint_count = hints.len() as u32;
        }
        if bytes.len() > capacity {
            return Err(nvn::Error::Invalid(
                "retained shader data exceeded its address plan",
            ));
        }
        bytes.resize(capacity, 0);
        for (dst, word) in bytes.chunks_exact_mut(4).zip(self.state.words()) {
            dst.copy_from_slice(&word.to_le_bytes());
        }
        Ok((bytes, self.state, spans))
    }
}
