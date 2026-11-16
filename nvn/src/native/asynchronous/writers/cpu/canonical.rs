//! Exact host counter operands use canonical bytes, never a guarded guest PTE.
use super::*;

struct CanonicalRead {
    coordinator: Arc<Coordinator>,
    id: u64,
}

impl Drop for CanonicalRead {
    fn drop(&mut self) {
        if let Ok(mut state) = self.coordinator.state.lock() {
            state.canonical_reads.remove(&self.id);
        }
        self.coordinator.released.notify_all();
    }
}

impl Writers {
    pub(in crate::native::asynchronous::writers) fn canonical_read_conflict(
        &self,
        ranges: &[(u64, u64)],
    ) -> bool {
        self.canonical_reads
            .values()
            .any(|&read| ranges.iter().any(|&write| overlaps(read, write)))
    }
}

impl CpuAccessReservations {
    /// Try a counter-data operand without admitting its whole native page.
    /// `None` retains the ordinary CPU visibility path for any actual producer
    /// or retained owner. This never releases a PTE or publishes GPU work.
    pub fn try_read_counter_data(&self, address: u64) -> Result<Option<[u8; 16]>, Error> {
        let range = (address, address.checked_add(16).ok_or(Error::Argument)?);
        let lease = {
            let mut state = self.coordinator.lock()?;
            state.healthy()?;
            let semantic = state.destinations.latest([range], None);
            let reserved_result = state.reserved_results.latest([range], None);
            let publication = state.publications.latest([range], None);
            let counter = state.counter_producers.iter().any(|(_, spans)| {
                spans.iter().any(|span| {
                    span.cpu_address
                        .is_some_and(|base| overlaps(range, (base, base.saturating_add(span.size))))
                })
            });
            let image = state.resident_textures.latest([range], None).is_some();
            if semantic.is_some()
                || reserved_result.is_some()
                || publication.is_some()
                || counter
                || image
            {
                trace(address, "producer-visibility-required");
                return Ok(None);
            }
            let id = state.next_access.checked_add(1).ok_or(Error::Argument)?;
            state.next_access = id;
            state.canonical_reads.insert(id, range);
            CanonicalRead {
                coordinator: self.coordinator.clone(),
                id,
            }
        };
        // No coordinator lock across Shadow or AddressSpace. The exact lease
        // already excludes new overlapping producers, including a writer in a
        // renderer loan that began before this consumer's metadata snapshot.
        for owner in self.coordinator.buffer_owner_snapshot()? {
            if owner.has_cpu_writer(range)? {
                trace(address, "retained-buffer-visibility-required");
                return Ok(None);
            }
        }
        self.coordinator.lock()?.healthy()?;
        let mut bytes = [0; 16];
        std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
        self.memory
            .lock()
            .map_err(|_| Error::Memory { address, size: 16 })?
            .canonical_read(::memory::GuestAddr::new(address), &mut bytes)
            .map_err(|_| Error::Memory { address, size: 16 })?;
        trace(address, "exact-canonical-read");
        drop(lease);
        Ok(Some(bytes))
    }
}

fn trace(address: u64, outcome: &str) {
    if platform::frame_trace::active() {
        platform::frame_trace::event(
            "counter_data_read",
            format_args!(
                "address={address:#x} bytes=16 outcome={outcome}; exact producer lease, native PTE unchanged"
            ),
        );
    }
}
