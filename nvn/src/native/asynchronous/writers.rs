//! Pending canonical writers are not completed write/version history. Each
//! recording loan publishes destinations before GPU use; independent physical
//! and canonical completion releases only that epoch's ownership.
use super::*;
use crate::native::virtual_pool::Span;
use std::sync::{Arc, Condvar, MutexGuard};

#[derive(Default)]
pub(super) struct Coordinator {
    state: Mutex<Writers>,
    released: Condvar,
    cpu_publication: std::sync::atomic::AtomicU64,
}

struct Access {
    ranges: Vec<(u64, u64)>,
    after: Option<ReplayEpoch>,
}

/// Exact CPU access reservation, retained through the actual memory operation.
/// It owns no frontend or guest-memory guard and releases on error or unwind.
#[must_use = "wait its captured epoch, then run the CPU access through this token"]
pub struct CpuAccess {
    coordinator: Arc<Coordinator>,
    id: u64,
    epoch: Option<ReplayEpoch>,
}

impl CpuAccess {
    pub fn replay_epoch(&self) -> Option<ReplayEpoch> {
        self.epoch
    }

    /// The reservation stays live through body, which must not wait on replay.
    /// Host copies run outside the frontend lock; short SDK operand reads may
    /// run under it. Neither holds a coordinator guard during memory access.
    pub fn run<T>(self, body: impl FnOnce() -> T) -> Result<T, Error> {
        {
            let state = self.coordinator.lock()?;
            state.healthy()?;
            let access = state.accesses.get(&self.id).ok_or(Error::Argument)?;
            if access.after.is_some() {
                return Err(Error::Unsupported(
                    "CPU access epoch has not physically committed".into(),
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
        self.coordinator
            .cpu_publication
            .fetch_update(
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
                |n| n.checked_add(1),
            )
            .expect("CPU source publication exhausted");
        // Poison stays visible to every waiter; do not turn failed ownership
        // into admission. Drop must still wake a writer to report that failure.
        if let Ok(mut state) = self.coordinator.state.lock() {
            state.accesses.remove(&self.id);
        }
        self.coordinator.released.notify_all();
    }
}

impl Coordinator {
    fn lock(&self) -> Result<MutexGuard<'_, Writers>, Error> {
        self.state.lock().map_err(|_| poisoned())
    }
}

fn poisoned() -> Error {
    Error::Unsupported("CPU/GPU access coordinator poisoned".into())
}

fn overlaps(a: (u64, u64), b: (u64, u64)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

#[derive(Default)]
pub(super) struct Writers {
    active: Option<ReplayEpoch>,
    completed: u64,
    counter_producers: Vec<(ReplayEpoch, Vec<Span>)>,
    faulted: bool,
    intervals: std::collections::BTreeMap<u64, Vec<(u64, u64)>>,
    accesses: HashMap<u64, Access>,
    // Survives renderer loans and released epochs in the texture experiment.
    resident_textures: HashMap<u64, (u64, u64)>,
    next_access: u64,
}

impl Writers {
    fn healthy(&self) -> Result<(), Error> {
        if self.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        Ok(())
    }

    fn cpu_conflict(&self, epoch: ReplayEpoch, ranges: &[(u64, u64)]) -> bool {
        self.accesses.values().any(|access| {
            // A CPU reservation waiting for THIS epoch cannot block its own
            // prerequisite. Completion activates it before a newer overlapping
            // writer may pass publication and access the actual bytes.
            access.after != Some(epoch)
                && access
                    .ranges
                    .iter()
                    .any(|&cpu| ranges.iter().any(|&gpu| overlaps(cpu, gpu)))
        })
    }

    fn insert(&mut self, epoch: ReplayEpoch, start: u64, end: u64) {
        if start == end {
            return;
        }
        let intervals = self.intervals.entry(epoch.0).or_default();
        let first = intervals.partition_point(|&(_, hi)| hi < start);
        let mut last = first;
        let mut lo = start;
        let mut hi = end;
        while let Some(&(a, b)) = intervals.get(last) {
            if a > hi {
                break;
            }
            lo = lo.min(a);
            hi = hi.max(b);
            last += 1;
        }
        intervals.splice(first..last, [(lo, hi)]);
    }
}

impl Runtime {
    pub(in crate::native) fn track_resident_texture(
        &self,
        serial: u64,
        span: Option<Span>,
    ) -> Result<(), Error> {
        if !self.experiment_c_texture_fence_policy() {
            return Ok(());
        }
        let mut state = self.asynchronous.writers.lock()?;
        state.healthy()?;
        if let Some(span) = span.filter(|span| span.cpu_address.is_some()) {
            let base = span.cpu_address.unwrap();
            state.resident_textures.insert(
                serial,
                (base, base.checked_add(span.size).ok_or(Error::Argument)?),
            );
        } else {
            state.resident_textures.remove(&serial);
        }
        Ok(())
    }

    pub(super) fn cpu_access_has_resident_textures(
        &self,
        access: &CpuAccess,
    ) -> Result<bool, Error> {
        if !Arc::ptr_eq(&self.asynchronous.writers, &access.coordinator) {
            return Err(Error::Argument);
        }
        let state = access.coordinator.lock()?;
        state.healthy()?;
        let access = state.accesses.get(&access.id).ok_or(Error::Argument)?;
        Ok(access.ranges.iter().any(|&cpu| {
            state
                .resident_textures
                .values()
                .any(|&image| overlaps(cpu, image))
        }))
    }

    pub(super) fn cpu_access_ranges(&self, access: &CpuAccess) -> Result<Vec<(u64, u64)>, Error> {
        if !Arc::ptr_eq(&self.asynchronous.writers, &access.coordinator) {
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
        if !Arc::ptr_eq(&self.asynchronous.writers, &access.coordinator) {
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
    pub(in crate::native) fn canonical_epoch_done(
        &self,
        epoch: ReplayEpoch,
    ) -> Result<bool, Error> {
        let writers = self.asynchronous.writers.lock()?;
        writers.healthy()?;
        Ok(writers.completed >= epoch.0)
    }

    pub(in crate::native) fn active_replay_epoch(&self) -> Result<ReplayEpoch, Error> {
        self.asynchronous
            .writers
            .lock()?
            .active
            .ok_or(Error::Argument)
    }

    pub(in crate::native) fn record_counter_producer(&self, address: u64) -> Result<(), Error> {
        let spans = self.gpu_spans(address, 16)?;
        let mut writers = self.asynchronous.writers.lock()?;
        writers.healthy()?;
        let epoch = writers.active.ok_or(Error::Argument)?;
        writers.counter_producers.push((epoch, spans));
        Ok(())
    }

    /// Reports are exact canonical ranges, independent of conservative future
    /// CPU-admission reservations. Current-loan conflicts cut and submit; they
    /// must never wait on their own as-yet-unpublished renderer prefix.
    pub(in crate::native) fn counter_span_dependency(&self, spans: &[Span]) -> Result<(), Error> {
        if !self.replay_recording {
            return Ok(());
        }
        if let Some(epoch) = self.pending_counter_epoch(spans)? {
            return Err(Error::ReplayDependency(epoch));
        }
        Ok(())
    }

    pub(in crate::native) fn pending_counter_epoch(
        &self,
        spans: &[Span],
    ) -> Result<Option<ReplayEpoch>, Error> {
        let writers = self.asynchronous.writers.lock()?;
        writers.healthy()?;
        for (epoch, producers) in writers.counter_producers.iter().rev() {
            if spans.iter().any(|a| {
                producers.iter().any(|b| {
                    (a.serial == b.serial
                        && overlaps(
                            (a.offset, a.offset.saturating_add(a.size)),
                            (b.offset, b.offset.saturating_add(b.size)),
                        ))
                        || a.cpu_address.zip(b.cpu_address).is_some_and(|(a0, b0)| {
                            overlaps(
                                (a0, a0.saturating_add(a.size)),
                                (b0, b0.saturating_add(b.size)),
                            )
                        })
                })
            }) {
                return Ok(Some(*epoch));
            }
        }
        Ok(None)
    }

    pub(in crate::native) fn counter_address_dependency(
        &self,
        address: u64,
        size: u64,
    ) -> Result<(), Error> {
        self.counter_span_dependency(&self.gpu_spans(address, size)?)
    }

    pub(in crate::native) fn previous_span_epoch(
        &self,
        spans: &[Span],
    ) -> Result<Option<ReplayEpoch>, Error> {
        let writers = self.asynchronous.writers.lock()?;
        writers.healthy()?;
        Ok(writers
            .intervals
            .iter()
            .rev()
            .find_map(|(&epoch, intervals)| {
                (Some(ReplayEpoch(epoch)) != writers.active
                    && spans.iter().any(|span| {
                        span.cpu_address.is_some_and(|base| {
                            intervals.iter().any(|&other| {
                                overlaps((base, base.saturating_add(span.size)), other)
                            })
                        })
                    }))
                .then_some(ReplayEpoch(epoch))
            }))
    }
    pub(in crate::native) fn publish_cpu_sources(&self) {
        self.asynchronous
            .writers
            .cpu_publication
            .fetch_update(
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
                |n| n.checked_add(1),
            )
            .expect("CPU source publication exhausted");
    }
    pub(in crate::native) fn source_publication_epoch(&self) -> u64 {
        self.asynchronous
            .writers
            .cpu_publication
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub(in crate::native) fn ensure_replay_healthy(&self) -> Result<(), Error> {
        self.asynchronous.writers.lock()?.healthy()
    }
    pub(in crate::native) fn wait_previous_writers(&self, spans: &[Span]) -> Result<(), Error> {
        let ranges: Vec<_> = spans
            .iter()
            .filter_map(|s| s.cpu_address.map(|a| (a, a.saturating_add(s.size))))
            .collect();
        self.wait_writer_epochs(Some(&ranges))
    }

    pub(in crate::native) fn wait_previous_writer_epochs(&self) -> Result<(), Error> {
        self.wait_writer_epochs(None)
    }

    fn wait_writer_epochs(&self, ranges: Option<&[(u64, u64)]>) -> Result<(), Error> {
        let coordinator = &self.asynchronous.writers;
        let mut writers = coordinator.lock()?;
        loop {
            writers.healthy()?;
            let blocked = writers.intervals.iter().any(|(&epoch, intervals)| {
                Some(ReplayEpoch(epoch)) != writers.active
                    && ranges.is_none_or(|ranges| {
                        ranges
                            .iter()
                            .any(|&cpu| intervals.iter().any(|&gpu| overlaps(cpu, gpu)))
                    })
            });
            if !blocked {
                return Ok(());
            }
            writers = coordinator.released.wait(writers).map_err(|_| poisoned())?;
        }
    }

    /// Reserve all source/destination ranges together; never hold one CPU
    /// reservation while waiting to acquire another overlapping GPU epoch.
    pub fn reserve_cpu_access(&self, ranges: &[(u64, u64)]) -> Result<CpuAccess, Error> {
        if self.asynchronous.replay_faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let ranges: Vec<_> = ranges
            .iter()
            .map(|&(address, size)| {
                Ok((address, address.checked_add(size).ok_or(Error::Argument)?))
            })
            .collect::<Result<_, Error>>()?;
        let mut state = self.asynchronous.writers.lock()?;
        state.healthy()?;
        let epoch = state
            .intervals
            .iter()
            .rev()
            .find_map(|(&epoch, intervals)| {
                ranges
                    .iter()
                    .any(|&cpu| intervals.iter().any(|&gpu| overlaps(cpu, gpu)))
                    .then_some(ReplayEpoch(epoch))
            });
        let id = state.next_access.checked_add(1).ok_or(Error::Argument)?;
        state.next_access = id;
        state.accesses.insert(
            id,
            Access {
                ranges,
                after: epoch,
            },
        );
        Ok(CpuAccess {
            coordinator: self.asynchronous.writers.clone(),
            id,
            epoch,
        })
    }

    pub(super) fn begin_pending_writes(
        &self,
        epoch: ReplayEpoch,
        intervals: &[(u64, u64)],
    ) -> Result<bool, Error> {
        let mut writers = self.asynchronous.writers.lock()?;
        writers.healthy()?;
        if writers.active.is_some() {
            return Err(Error::Unsupported(
                "previous GPU writer loan remains active".into(),
            ));
        }
        // Taking work holds the frontend lock: defer this head instead of
        // waiting there for an already admitted CPU copy to finish.
        if writers.cpu_conflict(epoch, intervals) {
            return Ok(false);
        }
        writers.active = Some(epoch);
        writers.intervals.entry(epoch.0).or_default();
        for &(start, end) in intervals {
            writers.insert(epoch, start, end);
        }
        Ok(true)
    }

    /// A sealed canonical prefix publishes every preceding CPU-visible owner,
    /// including resident dirtiness retained across internal hardware receipts.
    pub(super) fn complete_pending_writes_through(&self, epoch: ReplayEpoch) -> Result<(), Error> {
        let mut writers = self.asynchronous.writers.lock()?;
        writers.healthy()?;
        if writers.active.is_some_and(|active| active.0 <= epoch.0) {
            return Err(Error::Argument);
        }
        writers.intervals.retain(|&producer, _| producer > epoch.0);
        writers
            .counter_producers
            .retain(|(producer, _)| producer.0 > epoch.0);
        writers.completed = writers.completed.max(epoch.0);
        for access in writers.accesses.values_mut() {
            if access.after.is_some_and(|producer| producer.0 <= epoch.0) {
                access.after = None;
            }
        }
        self.asynchronous.writers.released.notify_all();
        Ok(())
    }

    /// Returning the renderer is not physical completion. Keep the published
    /// intervals until the independent completion worker has canonical proof.
    pub(super) fn finish_recording_writes(&self, epoch: ReplayEpoch) -> Result<(), Error> {
        let mut writers = self.asynchronous.writers.lock()?;
        writers.healthy()?;
        if writers.active != Some(epoch) {
            return Err(Error::Argument);
        }
        writers.active = None;
        Ok(())
    }

    pub(super) fn fault_pending_writes(&self) {
        if let Ok(mut writers) = self.asynchronous.writers.state.lock() {
            writers.faulted = true;
        }
        self.asynchronous.writers.released.notify_all();
    }

    pub(in crate::native) fn pending_gpu_spans(&self, spans: &[Span]) -> Result<(), Error> {
        let ranges: Vec<_> = spans
            .iter()
            .filter_map(|span| {
                span.cpu_address
                    .map(|base| Ok((base, base.checked_add(span.size).ok_or(Error::Argument)?)))
            })
            .collect::<Result<_, Error>>()?;
        let coordinator = &self.asynchronous.writers;
        let mut writers = coordinator.lock()?;
        writers.healthy()?;
        let Some(epoch) = writers.active else {
            return Ok(());
        };
        // The experiment's CPU consumer may need this renderer to materialize
        // retained images even after its writer epoch was released. Yield the
        // loan before a conflicting new destination, rather than waiting for
        // a reservation whose owner is itself waiting for this loan.
        if self.replay_recording
            && self.experiment_c_texture_fence_policy()
            && writers.cpu_conflict(epoch, &ranges)
        {
            return Err(Error::ReplayDependency(epoch));
        }
        if self.replay_recording
            && writers.accesses.values().any(|access| {
                access.after.is_some()
                    && access.after != Some(epoch)
                    && access
                        .ranges
                        .iter()
                        .any(|&cpu| ranges.iter().any(|&gpu| overlaps(cpu, gpu)))
            })
        {
            // Cut BEFORE publishing this not-yet-executed destination. A CPU
            // reservation created after a published destination must not be
            // admitted as if that semantic write had already happened.
            return Err(Error::ReplayDependency(epoch));
        }
        for &(base, end) in &ranges {
            // Physical/virtual/import aliases all resolve to these same
            // canonical CPU coordinates, with their actual slice offsets.
            // Device-only spans have no CPU destination or invented RAM.
            writers.insert(epoch, base, end);
        }
        // Publish BEFORE waiting: a later CPU access must queue behind this
        // epoch, not starve it. Condvar drops the metadata lock; this runs only
        // outside frontend/Space/catalog guards, before GPU setup/record/submit.
        while writers.cpu_conflict(epoch, &ranges) {
            writers = coordinator.released.wait(writers).map_err(|_| poisoned())?;
            writers.healthy()?;
            if writers.active != Some(epoch) {
                return Err(Error::Argument);
            }
        }
        Ok(())
    }

    pub(in crate::native) fn pending_texture_write(&self, serial: u64) -> Result<(), Error> {
        let texture = self.textures.get(&serial).ok_or(Error::Object(serial))?;
        let size = crate::native::texture_layout::layout(&texture.desc)
            .map_err(|e| Error::Unsupported(format!("texture writer layout: {e:?}")))?
            .size;
        // Admission remains allocation-scoped, including aliases. Canonical
        // completion writes only declared texel ranges; that does not silently
        // weaken reservations published before attachment/view resolution.
        let spans = self.gpu_spans(texture.storage, size)?;
        self.pending_gpu_spans(&spans)
    }
}
