//! Timestamp-only reports have a fixed counter word, not a fixed timestamp.
use super::*;
use crate::native::DeviceSession;

#[derive(Default)]
pub(super) struct Words(Vec<(u64, Span, u64)>);

impl Words {
    pub(super) fn record(&mut self, address: u64, spans: &[Span], mapping: u64) {
        if let [span] = spans
            && span.cpu_address.is_some()
            && span.size == 16
        {
            self.0.push((address, *span, mapping));
        }
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    pub(super) fn invalidate(&mut self, destinations: &[(u64, u64)]) {
        self.0.retain(|(_, span, _)| {
            let base = span.cpu_address.expect("timestamp word must be mapped");
            !destinations
                .iter()
                .any(|&range| overlaps((base, base + 8), range))
        });
    }

    fn contains(&self, address: u64, read: Span, mapping: u64) -> bool {
        read.size == 8
            && self.0.iter().any(|&(guest, written, generation)| {
                guest == address
                    && generation == mapping
                    && written.serial == read.serial
                    && written.pool == read.pool
                    && written.offset == read.offset
                    && written.cpu_address == read.cpu_address
            })
    }
}

impl DeviceSession {
    pub(in crate::native) fn recorded_timestamp_words(
        &self,
        addresses: [u64; 2],
        spans: [Span; 2],
        mapping: u64,
    ) -> Result<[bool; 2], Error> {
        let coordinator = &self.shared.sync.writers;
        if !self.phase.recording()
            || !coordinator
                .has_counter_producers
                .load(std::sync::atomic::Ordering::Acquire)
        {
            return Ok([false; 2]);
        }
        let writers = coordinator.lock()?;
        writers.healthy()?;
        // The recorder alone consumes this fact in the active epoch. It does
        // not publish bytes, bypass a GPU fault, or satisfy a CPU observer.
        Ok(std::array::from_fn(|i| {
            writers
                .timestamp_words
                .contains(addresses[i], spans[i], mapping)
        }))
    }
}
