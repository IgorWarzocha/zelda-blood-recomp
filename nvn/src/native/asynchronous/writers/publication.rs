//! Canonical GPU destinations and their exact dependency/admission boundaries.
use super::*;
use crate::native::DeviceSession;

fn aliases_overlap(a: &Span, b: &Span) -> bool {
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
}

impl DeviceSession {
    pub(in crate::native) fn record_counter_producer(
        &self,
        address: u64,
        fixed_value_mapping: Option<u64>,
    ) -> Result<(), Error> {
        let (spans, generation) = {
            let catalog = self.pool_catalog()?;
            let spans = catalog
                .spans(address, 16)
                .map_err(|error| error.context(format!("resolve GPU range {address:#x}+0x10")))?;
            (spans, catalog.mapping_generation())
        };
        let mut writers = self.shared.sync.writers.lock()?;
        writers.healthy()?;
        let epoch = writers.active.ok_or(Error::Argument)?;
        if writers.counter_producers.is_empty() {
            self.shared
                .sync
                .writers
                .has_counter_producers
                .store(true, std::sync::atomic::Ordering::Release);
        }
        if fixed_value_mapping == Some(generation) {
            writers.timestamp_words.record(address, &spans, generation);
        }
        writers.counter_index.insert_spans(epoch.0, &spans);
        for &span in &spans {
            writers.image_readers.invalidate(span);
            writers.buffer_readers.invalidate(span);
        }
        writers.counter_producers.push((epoch, spans));
        Ok(())
    }

    /// Reports are exact canonical ranges, independent of conservative future
    /// CPU-admission reservations. Current-loan conflicts cut and submit; they
    /// must never wait on their own as-yet-unpublished renderer prefix.
    pub(in crate::native) fn counter_span_dependency(&self, spans: &[Span]) -> Result<(), Error> {
        if !self.phase.recording() {
            return Ok(());
        }
        if let Some(epoch) = self.pending_counter_epoch(spans)? {
            return Err(Error::blocked_on_replay(epoch));
        }
        Ok(())
    }

    pub(in crate::native) fn pending_counter_epoch(
        &self,
        spans: &[Span],
    ) -> Result<Option<ReplayEpoch>, Error> {
        let coordinator = &self.shared.sync.writers;
        // The recording owner is also the only counter producer. Another
        // thread may retire reports, never record a new one during this loan.
        // An empty observation needs no lock; a positive one proves nothing.
        if self.phase.recording()
            && !coordinator
                .has_counter_producers
                .load(std::sync::atomic::Ordering::Acquire)
        {
            coordinator.healthy()?;
            return Ok(None);
        }
        let writers = coordinator.lock()?;
        writers.healthy()?;
        Ok(writers
            .counter_index
            .predecessor(spans, None)
            .map(ReplayEpoch))
    }

    pub(in crate::native::asynchronous) fn pending_counter_diagnostic(
        &self,
        spans: &[Span],
    ) -> Result<(usize, Vec<(ReplayEpoch, usize, Vec<Span>)>), Error> {
        let writers = self.shared.sync.writers.lock()?;
        let mut count = 0;
        let mut receipts = Vec::new();
        for (epoch, producers) in writers.counter_producers.iter().rev() {
            if !spans
                .iter()
                .any(|a| producers.iter().any(|b| aliases_overlap(a, b)))
            {
                continue;
            }
            count += 1;
            if receipts.len() < 4 {
                receipts.push((
                    *epoch,
                    producers.len(),
                    producers.iter().take(4).copied().collect(),
                ));
            }
        }
        Ok((count, receipts))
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
        let writers = self.shared.sync.writers.lock()?;
        writers.healthy()?;
        Ok(writers
            .intervals
            .latest(
                spans.iter().filter_map(|span| {
                    span.cpu_address
                        .map(|base| (base, base.saturating_add(span.size)))
                }),
                writers.active.map(|epoch| epoch.0),
            )
            .map(ReplayEpoch))
    }

    /// An internal canonical alias never accesses the guest PTE. Only real
    /// GPU destinations can hide their current bytes. Future host result stores
    /// are CPU reservations, not producers of the current atomic event value;
    /// its snapshot still checks the actual completed release provenance.
    pub(in crate::native) fn canonical_byte_consumer_boundary(
        &self,
        spans: &[Span],
        can_suspend: bool,
    ) -> Result<(), Error> {
        let coordinator = &self.shared.sync.writers;
        let mut writers = coordinator.lock()?;
        loop {
            writers.healthy()?;
            let excluded = self
                .phase
                .recording()
                .then_some(writers.active)
                .flatten()
                .map(|e| e.0);
            let ranges = || {
                spans
                    .iter()
                    .filter_map(|s| s.cpu_address.map(|a| (a, a + s.size)))
            };
            let semantic = writers.destinations.latest(ranges(), excluded);
            if platform::frame_trace::active() {
                platform::frame_trace::event(
                    "canonical_byte_dependency",
                    format_args!(
                        "spans={spans:?} semantic_epoch={semantic:?} page_epoch={:?} reserved_result_epoch={:?}",
                        writers.intervals.latest(ranges(), excluded),
                        writers.reserved_results.latest(ranges(), excluded)
                    ),
                );
            }
            let Some(epoch) = semantic else { return Ok(()) };
            if can_suspend {
                return Err(Error::blocked_on_replay(ReplayEpoch(epoch)));
            }
            writers = coordinator.released.wait(writers).map_err(|_| poisoned())?;
        }
    }

    pub(in crate::native) fn wait_previous_writers(&self, spans: &[Span]) -> Result<(), Error> {
        let ranges: Vec<_> = spans
            .iter()
            .filter_map(|s| s.cpu_address.map(|a| (a, a.saturating_add(s.size))))
            .collect();
        self.wait_writer_epochs(Some(&ranges))
    }

    fn wait_writer_epochs(&self, ranges: Option<&[(u64, u64)]>) -> Result<(), Error> {
        let coordinator = &self.shared.sync.writers;
        let mut writers = coordinator.lock()?;
        loop {
            writers.healthy()?;
            let excluded = writers.active.map(|epoch| epoch.0);
            let blocked = ranges.map_or_else(
                || writers.intervals.has_other_epoch(excluded),
                |ranges| {
                    writers
                        .intervals
                        .latest(ranges.iter().copied(), excluded)
                        .is_some()
                },
            );
            if !blocked {
                return Ok(());
            }
            writers = coordinator.released.wait(writers).map_err(|_| poisoned())?;
        }
    }

    pub(in crate::native) fn pending_gpu_spans(&self, spans: &[Span]) -> Result<(), Error> {
        if spans.iter().all(|span| span.cpu_address.is_none()) {
            // No CPU coordinate can intersect a page guard, access reservation
            // or canonical CPU read. Preserve poison and coordinator failures;
            // GPU recording, writer epochs and completion remain with callers.
            assert!(!self.shared.memory.is_poisoned(), "guest memory poisoned");
            self.ensure_replay_healthy()?;
            observe_device_only_admission(spans.len());
            return Ok(());
        }
        let guarded = self.native_gpu_guard_active();
        // The per-range native guard path always admits one mapped span.
        // Keep its geometry on the stack; the admission and PTE boundaries
        // below remain identical to the general multi-span route.
        let single = match spans {
            [span] => span.cpu_address.map(|base| (base, span.size)),
            _ => None,
        };
        let single_destination;
        let single_range;
        let destinations: std::borrow::Cow<'_, [(u64, u64)]>;
        let ranges: std::borrow::Cow<'_, [(u64, u64)]>;
        if let Some((base, size)) = single {
            let end = base.checked_add(size).ok_or(Error::Argument)?;
            single_destination = [(base, end)];
            single_range = [if guarded && size != 0 {
                (
                    base & !(::memory::PAGE_SIZE - 1),
                    end.checked_add(::memory::PAGE_SIZE - 1)
                        .ok_or(Error::Argument)?
                        & !(::memory::PAGE_SIZE - 1),
                )
            } else {
                (base, end)
            }];
            destinations = std::borrow::Cow::Borrowed(&single_destination);
            ranges = std::borrow::Cow::Borrowed(&single_range);
        } else {
            destinations = std::borrow::Cow::Owned(
                spans
                    .iter()
                    .filter_map(|span| {
                        span.cpu_address.map(|base| {
                            Ok((base, base.checked_add(span.size).ok_or(Error::Argument)?))
                        })
                    })
                    .collect::<Result<Vec<_>, Error>>()?,
            );
            ranges = std::borrow::Cow::Owned(
                spans
                    .iter()
                    .filter_map(|span| {
                        span.cpu_address.map(|base| {
                            let end = base.checked_add(span.size).ok_or(Error::Argument)?;
                            if guarded && span.size != 0 {
                                Ok((
                                    base & !(::memory::PAGE_SIZE - 1),
                                    end.checked_add(::memory::PAGE_SIZE - 1)
                                        .ok_or(Error::Argument)?
                                        & !(::memory::PAGE_SIZE - 1),
                                ))
                            } else {
                                Ok((base, end))
                            }
                        })
                    })
                    .collect::<Result<Vec<_>, Error>>()?,
            );
        }
        let coordinator = &self.shared.sync.writers;
        let mut writers = coordinator.lock()?;
        writers.healthy()?;
        if let Some((calls, singles, mapped)) = &mut writers.mapped_admission_observation {
            *calls += 1;
            *singles += u64::from(single.is_some());
            *mapped += destinations.len() as u64;
            if *calls >= 4096 && calls.is_power_of_two() {
                eprintln!(
                    "nvn: mapped GPU admission calls={calls} single_stack={singles} mapped_spans={mapped}; original reservation and PTE boundaries retained"
                );
            }
        }
        let Some(epoch) = writers.active else {
            return Ok(());
        };
        // A CPU consumer may need this renderer to materialize
        // retained images even after its writer epoch was released. Yield the
        // loan before a conflicting new destination, rather than waiting for
        // a reservation whose owner is itself waiting for this loan.
        if self.phase.recording()
            && ((guarded && writers.cpu_conflict(epoch, &ranges))
                || writers.canonical_read_conflict(&destinations))
        {
            return Err(Error::blocked_on_replay(epoch));
        }
        if self.phase.recording()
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
            return Err(Error::blocked_on_replay(epoch));
        }
        for &(base, end) in ranges.iter() {
            // Physical/virtual/import aliases all resolve to these same
            // canonical CPU coordinates, with their actual slice offsets.
            // Device-only spans have no CPU destination or invented RAM.
            writers.insert(epoch, base, end);
        }
        writers.timestamp_words.invalidate(&destinations);
        for &(base, end) in destinations.iter() {
            writers.destinations.insert(epoch.0, base, end);
        }
        // Publish BEFORE waiting: a later CPU access must queue behind this
        // epoch, not starve it. Condvar drops the metadata lock; this runs only
        // outside frontend/Space/catalog guards, before GPU setup/record/submit.
        while writers.cpu_conflict(epoch, &ranges) || writers.canonical_read_conflict(&destinations)
        {
            writers = coordinator.released.wait(writers).map_err(|_| poisoned())?;
            writers.healthy()?;
            if writers.active != Some(epoch) {
                return Err(Error::Argument);
            }
        }
        Ok(())
    }

    pub(in crate::native) fn pending_texture_write(&self, serial: u64) -> Result<(), Error> {
        let texture = self
            .shared
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        let size = texture.layout.size;
        // Admission remains allocation-scoped, including aliases. Canonical
        // completion writes only declared texel ranges; that does not silently
        // weaken reservations published before attachment/view resolution.
        let spans = texture.spans(self, size)?;
        self.pending_gpu_spans(&spans)
    }
}

fn observe_device_only_admission(spans: usize) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static CALLS: AtomicU64 = AtomicU64::new(0);
    static SPANS: AtomicU64 = AtomicU64::new(0);
    SPANS.fetch_add(spans as u64, Relaxed);
    let calls = CALLS.fetch_add(1, Relaxed) + 1;
    if calls.is_power_of_two() {
        eprintln!(
            "nvn: device-only CPU destination admissions calls={calls} spans={}; current mappings have no CPU address, memory poison and coordinator health checked; GPU writes and publication unchanged, not completion",
            SPANS.load(Relaxed),
        );
    }
}
