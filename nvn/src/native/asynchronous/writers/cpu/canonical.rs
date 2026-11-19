//! Exact read-only host operands use canonical bytes, never a guarded guest PTE.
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
    /// Canonical aliases touch exact bytes without admitting their guest PTEs.
    /// Retain the ordinary reservation and protect disjoint destination-page
    /// owners across the controlled CPU store instead of publishing neighbors.
    pub fn try_guarded_copy(
        &self,
        access: &CpuAccess,
        dst: u64,
        src: u64,
        size: u64,
    ) -> Result<Result<bool, ::memory::Error>, Error> {
        if !Arc::ptr_eq(&self.coordinator, &access.coordinator) {
            return Err(Error::Argument);
        }
        let Ok(byte_count) = usize::try_from(size) else {
            return Ok(Ok(false));
        };
        if byte_count == 0
            || byte_count > ::memory::AddressSpace::SHARED_CPU_COPY_LIMIT
            || !self.guard.as_ref().is_some_and(|guard| guard.is_active())
        {
            return Ok(Ok(false));
        }
        let mask = ::memory::PAGE_SIZE - 1;
        let source = (src, src.checked_add(size).ok_or(Error::Argument)?);
        let destination = (
            dst & !mask,
            dst.checked_add(size)
                .and_then(|end| end.checked_add(mask))
                .ok_or(Error::Argument)?
                & !mask,
        );
        let ranges = [source, destination];
        let (_leases, pending_epoch) = {
            let mut state = self.coordinator.lock()?;
            state.healthy()?;
            let reservation = state.accesses.get(&access.id).ok_or(Error::Argument)?;
            if !ranges.iter().all(|&(lo, hi)| {
                reservation
                    .ranges
                    .iter()
                    .any(|&(start, end)| start <= lo && hi <= end)
            }) {
                return Err(Error::Argument);
            }
            let pending_epoch = reservation.after.is_some();
            // Active destination-page publications keep the ordinary route.
            // A producer elsewhere on the source page does not affect this
            // exact source. Retained buffer neighbors are checked below.
            if state.has_canonical_producer(&ranges) {
                return Ok(Ok(false));
            }
            // A page reservation waiting for epoch E intentionally does not
            // block E. These independent leases also exclude new E writes,
            // without completing or changing that original prerequisite.
            let first = state.next_access.checked_add(1).ok_or(Error::Argument)?;
            let last = first.checked_add(1).ok_or(Error::Argument)?;
            state.next_access = last;
            let leases = [first, last].map(|id| {
                state
                    .canonical_reads
                    .insert(id, ranges[(id - first) as usize]);
                CanonicalRead {
                    coordinator: self.coordinator.clone(),
                    id,
                }
            });
            (leases, pending_epoch)
        };
        // Release the coordinator before acquiring any Shadow. The leases
        // freeze new destination-page admissions while all registered owner
        // proofs are checked, the actual copy runs and valid proofs renew.
        let owners = self.coordinator.buffer_owner_cpu_candidates(&ranges)?;
        self.coordinator.healthy()?;
        std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
        crate::native::replay::pools::BufferOwner::try_shared_cpu_copy(
            &owners,
            &self.memory,
            dst,
            src,
            byte_count,
            pending_epoch,
        )
    }

    /// Try a counter-data operand without admitting its whole native page.
    /// `None` retains the ordinary CPU visibility path for any actual producer
    /// or retained owner. This never releases a PTE or publishes GPU work.
    pub fn try_read_counter_data(&self, address: u64) -> Result<Option<[u8; 16]>, Error> {
        let Some(_lease) = self.coordinator.try_canonical_read(address, 16)? else {
            trace(address, "producer-visibility-required");
            return Ok(None);
        };
        let mut bytes = [0; 16];
        self.memory
            .lock()
            .map_err(|_| Error::Memory { address, size: 16 })?
            .canonical_read(::memory::GuestAddr::new(address), &mut bytes)
            .map_err(|_| Error::Memory { address, size: 16 })?;
        trace(address, "exact-canonical-read");
        Ok(Some(bytes))
    }
}

impl CpuAccess {
    pub(in crate::native) fn try_read_operand<T>(
        &self,
        address: u64,
        size: u64,
        body: impl FnOnce() -> Result<T, Error>,
    ) -> Result<Option<T>, Error> {
        let Some(_lease) = self.coordinator.try_canonical_read(address, size)? else {
            return Ok(None);
        };
        body().map(Some)
    }
}

impl Coordinator {
    fn try_canonical_read(
        self: &Arc<Self>,
        address: u64,
        size: u64,
    ) -> Result<Option<CanonicalRead>, Error> {
        let range = (address, address.checked_add(size).ok_or(Error::Argument)?);
        let lease = {
            let mut state = self.lock()?;
            state.healthy()?;
            if state.has_canonical_producer(&[range]) {
                return Ok(None);
            }
            let id = state.next_access.checked_add(1).ok_or(Error::Argument)?;
            state.next_access = id;
            state.canonical_reads.insert(id, range);
            CanonicalRead {
                coordinator: self.clone(),
                id,
            }
        };
        // No coordinator lock across Shadow or AddressSpace. The exact lease
        // already excludes new overlapping producers, including a writer in a
        // renderer loan that began before this consumer's metadata snapshot.
        for owner in self.buffer_owner_cpu_candidates(&[range])? {
            if owner.has_cpu_writer(range)? {
                return Ok(None);
            }
        }
        self.healthy()?;
        std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
        Ok(Some(lease))
    }
}

impl Writers {
    fn has_canonical_producer(&self, ranges: &[(u64, u64)]) -> bool {
        let ranges = || ranges.iter().copied();
        self.destinations.latest(ranges(), None).is_some()
            || self.reserved_results.latest(ranges(), None).is_some()
            || self.publications.latest(ranges(), None).is_some()
            || self.counter_index.cpu_predecessor(ranges()).is_some()
            || self.resident_textures.latest(ranges(), None).is_some()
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
