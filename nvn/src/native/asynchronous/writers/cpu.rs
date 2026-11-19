//! CPU reservations stay live through memory access and publish on release.
use super::*;
use crate::native::DeviceSession;
mod canonical;
mod visibility_neighbors;

/// Narrow CPU admission handle sharing the runtime's writer ownership ledger.
/// It never borrows the graphics frontend or the renderer.
#[derive(Clone)]
pub struct CpuAccessReservations {
    coordinator: Arc<Coordinator>,
    memory: Arc<Mutex<::memory::AddressSpace>>,
    resident_visibility: bool,
    guard: Option<::memory::CpuGuard>,
}

/// Exact CPU access reservation, retained through the actual memory operation.
/// It owns no frontend or guest-memory guard and releases on error or unwind.
#[must_use = "publish captured producer bytes, then run the CPU access through this token"]
pub struct CpuAccess {
    pub(super) coordinator: Arc<Coordinator>,
    pub(super) id: u64,
    pub(super) epoch: Option<ReplayEpoch>,
    initial_visibility: bool,
    publish_on_release: bool,
}

impl CpuAccess {
    pub(in crate::native::asynchronous) fn id(&self) -> u64 {
        self.id
    }

    pub fn replay_epoch(&self) -> Option<ReplayEpoch> {
        self.epoch
    }

    /// Only a typed CPU-read implementation may select this release effect.
    /// It still excludes writers and wakes them after the actual read.
    pub(in crate::native) fn recording_read(mut self) -> Self {
        self.publish_on_release = false;
        self
    }

    /// The reservation stays live through body, which must not wait on replay.
    /// Host copies run outside the frontend lock; short SDK operand reads may
    /// run under it. Neither holds a coordinator guard during memory access.
    pub fn run<T>(self, body: impl FnOnce() -> T) -> Result<T, Error> {
        if self.epoch.is_none() {
            // The live token excludes every later overlapping destination.
            // Only completion can change `after`, and only toward readiness.
            self.coordinator.healthy()?;
        } else {
            let state = self.coordinator.lock()?;
            state.healthy()?;
            let access = state.accesses.get(&self.id).ok_or(Error::Argument)?;
            if access.after.is_some() {
                return Err(Error::Unsupported(
                    "CPU reservation has not acquired checked canonical bytes".into(),
                ));
            }
        }
        std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
        let value = body();
        drop(self);
        Ok(value)
    }
}

impl Drop for CpuAccess {
    fn drop(&mut self) {
        if self.publish_on_release {
            self.coordinator
                .cpu_publication
                .try_update(
                    std::sync::atomic::Ordering::AcqRel,
                    std::sync::atomic::Ordering::Acquire,
                    |n| n.checked_add(1),
                )
                .expect("CPU source publication exhausted");
        }
        // Poison stays visible to every waiter; do not turn failed ownership
        // into admission. Drop must still wake a writer to report that failure.
        if let Ok(mut state) = self.coordinator.state.lock() {
            // Accepted publications still need this exact entry if the consumer
            // is cancelled before their physical and canonical completion.
            let retire = match state.accesses.get_mut(&self.id) {
                Some(access) if access.consumer_alive => {
                    access.consumer_alive = false;
                    access.publication_retentions == 0
                }
                _ => {
                    let _ = state.failure.set(Error::Argument);
                    false
                }
            };
            if retire {
                state.accesses.remove(&self.id);
            }
        }
        self.coordinator.released.notify_all();
    }
}

impl DeviceSession {
    pub(in crate::native) fn track_resident_texture(
        &self,
        serial: u64,
        span: Option<Span>,
    ) -> Result<(), Error> {
        let mut state = self.shared.sync.writers.lock()?;
        state.healthy()?;
        if let Some(span) = span.filter(|span| span.cpu_address.is_some()) {
            let base = span.cpu_address.unwrap();
            let end = base.checked_add(span.size).ok_or(Error::Argument)?;
            state.resident_textures.release_epoch(serial);
            state.resident_textures.insert(serial, base, end);
        } else {
            state.resident_textures.release_epoch(serial);
        }
        Ok(())
    }
}
impl Runtime {
    pub(in crate::native::asynchronous) fn cpu_access_has_resident_textures(
        &self,
        access: &CpuAccess,
    ) -> Result<bool, Error> {
        if !Arc::ptr_eq(&self.shared.sync.writers, &access.coordinator) {
            return Err(Error::Argument);
        }
        let state = access.coordinator.lock()?;
        state.healthy()?;
        let access = state.accesses.get(&access.id).ok_or(Error::Argument)?;
        Ok(state
            .resident_textures
            .latest(access.ranges.iter().copied(), None)
            .is_some())
    }

    pub(in crate::native::asynchronous) fn cpu_access_ranges(
        &self,
        access: &CpuAccess,
    ) -> Result<Vec<(u64, u64)>, Error> {
        if !Arc::ptr_eq(&self.shared.sync.writers, &access.coordinator) {
            return Err(Error::Argument);
        }
        let state = access.coordinator.lock()?;
        state.healthy()?;
        Ok(state
            .accesses
            .get(&access.id)
            .ok_or(Error::Argument)?
            .ranges
            .iter()
            .map(|&(start, end)| (start, end - start))
            .collect())
    }

    pub(in crate::native) fn cpu_access_ready(&self, access: &CpuAccess) -> Result<bool, Error> {
        if !Arc::ptr_eq(&self.shared.sync.writers, &access.coordinator) {
            return Err(Error::Argument);
        }
        let state = access.coordinator.lock()?;
        state.healthy()?;
        Ok(state
            .accesses
            .get(&access.id)
            .ok_or(Error::Argument)?
            .after
            .is_none())
    }

    /// Clone CPU admission independently of the graphics frontend lock.
    pub fn cpu_access_reservations(&self) -> CpuAccessReservations {
        CpuAccessReservations {
            coordinator: self.shared.sync.writers.clone(),
            memory: self.shared.memory.clone(),
            resident_visibility: true,
            guard: self
                .shared
                .memory
                .lock()
                .expect("guest memory poisoned")
                .cpu_guard(),
        }
    }

    pub fn reserve_cpu_access(&self, ranges: &[(u64, u64)]) -> Result<CpuAccess, Error> {
        self.cpu_access_reservations().reserve_cpu_access(ranges)
    }

    pub(in crate::native::asynchronous) fn reserve_native_fault_page(
        &self,
        page: u64,
    ) -> Result<CpuAccess, Error> {
        self.cpu_access_reservations().reserve_access(
            &[(page, ::memory::PAGE_SIZE)],
            PrefixVisibility::NativeFault,
        )
    }
}
impl DeviceSession {
    pub(in crate::native) fn publish_cpu_sources(&self) {
        self.shared
            .sync
            .writers
            .cpu_publication
            .try_update(
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
                |n| n.checked_add(1),
            )
            .expect("CPU source publication exhausted");
    }

    pub(in crate::native) fn source_publication_epoch(&self) -> u64 {
        self.shared
            .sync
            .writers
            .cpu_publication
            .load(std::sync::atomic::Ordering::Acquire)
    }
}

impl CpuAccessReservations {
    /// Reserve all source/destination ranges together; never hold one CPU
    /// reservation while waiting to acquire another overlapping GPU epoch.
    pub fn reserve_cpu_access(&self, ranges: &[(u64, u64)]) -> Result<CpuAccess, Error> {
        self.reserve_access(ranges, PrefixVisibility::None)
    }

    pub fn reserve_cpu_copy(&self, dst: u64, src: u64, size: u64) -> Result<CpuAccess, Error> {
        self.reserve_access(&[(src, size), (dst, size)], PrefixVisibility::Copy)
    }

    fn reserve_access(
        &self,
        ranges: &[(u64, u64)],
        prefix_visibility: PrefixVisibility,
    ) -> Result<CpuAccess, Error> {
        let guarded = self.guard.as_ref().is_some_and(|guard| guard.is_active());
        let mut ranges: Vec<_> = ranges
            .iter()
            .filter(|(_, size)| *size != 0)
            .map(|&(address, size)| {
                let end = address.checked_add(size).ok_or(Error::Argument)?;
                if guarded {
                    let mask = ::memory::PAGE_SIZE - 1;
                    Ok((
                        address & !mask,
                        end.checked_add(mask).ok_or(Error::Argument)? & !mask,
                    ))
                } else {
                    Ok((address, end))
                }
            })
            .collect::<Result<_, Error>>()?;
        ranges.sort_unstable();
        let mut merged: Vec<(u64, u64)> = Vec::with_capacity(ranges.len());
        for (start, end) in ranges {
            if let Some(last) = merged.last_mut().filter(|last| start <= last.1) {
                last.1 = last.1.max(end);
            } else {
                merged.push((start, end));
            }
        }
        let ranges = merged;
        let mut state = self.coordinator.lock()?;
        state.healthy()?;
        let epoch = state
            .intervals
            .latest(ranges.iter().copied(), None)
            .map(ReplayEpoch);
        // Establish visibility while publishing this exact reservation. New
        // GPU writes must pass the same owner before arming pages or creating
        // dirty image ownership. Retained image transfers preserve their old
        // backing coverage, so a clean verdict remains valid until token drop.
        let initial_visibility = epoch.is_some()
            || self.guard.as_ref().is_some_and(|guard| {
                ranges
                    .iter()
                    .any(|&(start, end)| guard.overlaps(start, end - start))
            })
            || (self.resident_visibility
                && state
                    .resident_textures
                    .latest(ranges.iter().copied(), None)
                    .is_some());
        let id = state.next_access.checked_add(1).ok_or(Error::Argument)?;
        state.next_access = id;
        for &(start, end) in &ranges {
            state
                .image_readers
                .invalidate_cpu(start, end.saturating_sub(start));
        }
        state.accesses.insert(
            id,
            Access {
                ranges,
                after: epoch,
                visibility_attention: None,
                prefix_visibility: match prefix_visibility {
                    PrefixVisibility::Copy if epoch.is_some() => PrefixVisibility::None,
                    _ if !guarded => PrefixVisibility::None,
                    route => route,
                },
                consumer_alive: true,
                publication_retentions: 0,
            },
        );
        Ok(CpuAccess {
            coordinator: self.coordinator.clone(),
            id,
            epoch,
            initial_visibility,
            publish_on_release: true,
        })
    }

    /// A live reservation excludes newer overlapping writers. Only captured
    /// producers or retained dirty textures require a renderer visibility loan.
    pub fn cpu_access_needs_visibility(&self, access: &CpuAccess) -> Result<bool, Error> {
        if !Arc::ptr_eq(&self.coordinator, &access.coordinator) {
            return Err(Error::Argument);
        }
        if !access.initial_visibility {
            self.coordinator.healthy()?;
            return Ok(false);
        }
        let state = self.coordinator.lock()?;
        state.healthy()?;
        let access = state.accesses.get(&access.id).ok_or(Error::Argument)?;
        Ok(access.after.is_some()
            || self.guard.as_ref().is_some_and(|guard| {
                access
                    .ranges
                    .iter()
                    .any(|&(start, end)| guard.overlaps(start, end - start))
            })
            || (self.resident_visibility
                && state
                    .resident_textures
                    .latest(access.ranges.iter().copied(), None)
                    .is_some()))
    }
}
