//! CPU publication retires exact bytes while unrelated epochs remain pending.
use super::*;
use crate::native::DeviceSession;
use std::sync::atomic::Ordering;
mod lease;

#[derive(Clone)]
pub(in crate::native::asynchronous) struct CpuPublication {
    id: u64,
    prerequisite: Option<ReplayEpoch>,
    fault_prerequisite: Option<ReplayEpoch>,
    ranges: Vec<(u64, u64)>,
    lease: Option<Arc<lease::PublicationLease>>,
    // Independent physical batching lease. It neither participates in the
    // consumer's after/fault epoch nor admits any additional native PTEs.
    pub(in crate::native::asynchronous) neighbor_lease: Option<Arc<CpuAccess>>,
}

/// Buffer publication attached to an already-recording replay prefix. This
/// keeps the reservation alive without admitting a new CPU/visibility epoch.
pub(in crate::native) struct JoinedVisibility {
    pub id: u64,
    pub epoch: ReplayEpoch,
    pub ranges: Vec<(u64, u64)>,
    pub native_fault: bool,
    prerequisite: Option<ReplayEpoch>,
    _lease: Arc<lease::PublicationLease>,
}

impl Writers {
    pub(super) fn cpu_publication_dependencies(&self, ranges: &[(u64, u64)]) -> Vec<(u64, u64)> {
        let mut dependencies = ranges.to_vec();
        // Image CPU materialization publishes that retained owner's texels,
        // not just the faulting word. Order every older canonical alias copy
        // it can touch, including outside the originally requested page.
        dependencies.extend(self.resident_textures.overlapping_ranges(ranges));
        dependencies
    }
}

impl DeviceSession {
    pub(in crate::native) fn join_waiting_cpu_visibility(
        &self,
    ) -> Result<Option<JoinedVisibility>, Error> {
        let coordinator = &self.shared.sync.writers;
        let mut writers = coordinator.lock()?;
        writers.healthy()?;
        let epoch = writers.active.ok_or(Error::Argument)?;
        let candidate = writers
            .accesses
            .iter()
            .filter(|(_, access)| {
                !matches!(access.prefix_visibility, PrefixVisibility::None)
                    && access.consumer_alive
                    && access.visibility_attention == Some(true)
                    && access.publication_retentions == 0
                    && access.ranges.iter().map(|(lo, hi)| hi - lo).sum::<u64>()
                        <= 16 * ::memory::PAGE_SIZE
            })
            .filter(|(_, access)| {
                let ranges = || access.ranges.iter().copied();
                let latest = writers.intervals.latest(ranges(), None).map(ReplayEpoch);
                latest == access.after
                    && latest.is_none_or(|producer| {
                        matches!(access.prefix_visibility, PrefixVisibility::NativeFault)
                            && producer.0 <= epoch.0
                    })
                    && writers.publications.latest(ranges(), None).is_none()
                    && writers.resident_textures.latest(ranges(), None).is_none()
                    && writers.counter_index.cpu_predecessor(ranges()).is_none()
            })
            .min_by_key(|(id, _)| **id)
            .map(|(&id, access)| {
                (
                    id,
                    matches!(access.prefix_visibility, PrefixVisibility::NativeFault),
                    access.after,
                    access
                        .ranges
                        .iter()
                        .map(|&(lo, hi)| (lo, hi - lo))
                        .collect(),
                )
            });
        let Some((id, native_fault, prerequisite, ranges)) = candidate else {
            return Ok(None);
        };
        let lease = lease::PublicationLease::acquire(coordinator, &mut writers, epoch, id)?;
        Ok(Some(JoinedVisibility {
            id,
            epoch,
            ranges,
            native_fault,
            prerequisite,
            _lease: lease,
        }))
    }
}
impl Runtime {
    pub(in crate::native::asynchronous) fn clear_cpu_visibility_request(
        &self,
        access: &CpuAccess,
    ) -> Result<(), Error> {
        if !Arc::ptr_eq(&self.shared.sync.writers, &access.coordinator) {
            return Err(Error::Argument);
        }
        let mut writers = access.coordinator.lock()?;
        writers.healthy()?;
        writers
            .accesses
            .get_mut(&access.id)
            .ok_or(Error::Argument)?
            .visibility_attention = None;
        Ok(())
    }

    pub(in crate::native::asynchronous) fn request_cpu_visibility(
        &self,
        access: &CpuAccess,
        renderer_needed: bool,
    ) -> Result<Option<CpuPublication>, Error> {
        if !Arc::ptr_eq(&self.shared.sync.writers, &access.coordinator) {
            return Err(Error::Argument);
        }
        let mut writers = access.coordinator.lock()?;
        writers.healthy()?;
        let reservation = writers.accesses.get(&access.id).ok_or(Error::Argument)?;
        let ranges = reservation.ranges.clone();
        let dependencies = writers.cpu_publication_dependencies(&ranges);
        // An immutable older CPU copy must publish before this new snapshot;
        // otherwise its later application could overwrite the newer bytes.
        if writers
            .publications
            .latest(dependencies.iter().copied(), None)
            .is_some()
        {
            writers
                .accesses
                .get_mut(&access.id)
                .unwrap()
                .visibility_attention = renderer_needed.then_some(false);
            return Ok(None);
        }
        let attention = &mut writers
            .accesses
            .get_mut(&access.id)
            .unwrap()
            .visibility_attention;
        let previous = std::mem::replace(attention, renderer_needed.then_some(true));
        if renderer_needed && previous != Some(true) && self.replay_in_flight() {
            access
                .coordinator
                .event_attention
                .fetch_add(1, Ordering::Release);
        }
        // An image publication also touches its owned texels outside the CPU
        // page. Validate those actual producers too, without broadening this
        // reservation or retiring their unrequested ownership intervals.
        let fault_prerequisite = writers
            .intervals
            .latest(dependencies, None)
            .into_iter()
            .chain(access.epoch.map(|epoch| epoch.0))
            .max()
            .map(ReplayEpoch);
        Ok(Some(CpuPublication {
            id: access.id,
            prerequisite: access.epoch,
            fault_prerequisite,
            ranges,
            lease: None,
            neighbor_lease: None,
        }))
    }
}
impl DeviceSession {
    pub(in crate::native::asynchronous) fn cpu_visibility_waiting_for_renderer(
        &self,
    ) -> Result<bool, Error> {
        let writers = self.shared.sync.writers.lock()?;
        writers.healthy()?;
        Ok(writers.accesses.values().any(|access| {
            access.visibility_attention.is_some()
                && writers
                    .publications
                    .latest(writers.cpu_publication_dependencies(&access.ranges), None)
                    .is_none()
        }))
    }
}
impl Runtime {
    pub(in crate::native::asynchronous) fn begin_cpu_publication(
        &self,
        epoch: ReplayEpoch,
        publication: &mut CpuPublication,
    ) -> Result<(), Error> {
        let mut writers = self.shared.sync.writers.lock()?;
        writers.healthy()?;
        if publication.lease.is_some() {
            return Err(Error::Argument);
        }
        publication.lease = Some(lease::PublicationLease::acquire(
            &self.shared.sync.writers,
            &mut writers,
            epoch,
            publication.id,
        )?);
        // Later unrelated verdicts cannot become this consumer's dependency.
        writers.active_fault_limit = Some(publication.fault_prerequisite.unwrap_or(ReplayEpoch(0)));
        Ok(())
    }

    pub(in crate::native::asynchronous) fn complete_cpu_publication(
        &self,
        epoch: ReplayEpoch,
        publication: CpuPublication,
    ) -> Result<(), Error> {
        let mut writers = self.shared.sync.writers.lock()?;
        writers.healthy()?;
        if writers.active == Some(epoch)
            || writers.fault_checks.contains_key(&epoch.0)
            || writers
                .fault_checks
                .range(..=publication.fault_prerequisite.map_or(0, |e| e.0))
                .next()
                .is_some()
        {
            return Err(Error::Argument);
        }
        writers.release_cpu_producer_ranges(publication.prerequisite, &publication.ranges);
        writers.intervals.release_epoch(epoch.0);
        writers.destinations.release_epoch(epoch.0);
        writers.reserved_results.release_epoch(epoch.0);
        // Do not advance the contiguous canonical frontier over earlier work.
        writers.completed_visibility.insert(epoch.0);
        loop {
            let next = writers.completed + 1;
            if !writers.completed_visibility.remove(&next) {
                break;
            }
            writers.completed = next;
        }
        writers.refresh_cpu_prerequisites();
        let access = writers
            .accesses
            .get_mut(&publication.id)
            .ok_or(Error::Argument)?;
        if access.after.is_some() {
            return Err(Error::Unsupported(
                "CPU visibility left an unpublished producer".into(),
            ));
        }
        access.visibility_attention = None;
        self.shared.sync.writers.released.notify_all();
        Ok(())
    }

    pub(in crate::native::asynchronous) fn register_cpu_visibility_dependencies(
        &self,
        epoch: ReplayEpoch,
        publication: &CpuPublication,
    ) -> Result<(), Error> {
        let dependencies = {
            let writers = self.shared.sync.writers.lock()?;
            writers.healthy()?;
            writers.cpu_publication_dependencies(&publication.ranges)
        };
        self.register_cpu_publications(epoch, &dependencies)
    }

    pub(in crate::native::asynchronous) fn register_cpu_publications(
        &self,
        epoch: ReplayEpoch,
        ranges: &[(u64, u64)],
    ) -> Result<(), Error> {
        let mut writers = self.shared.sync.writers.lock()?;
        writers.healthy()?;
        writers.publications.begin(epoch.0);
        for &(start, end) in ranges {
            writers.publications.insert(epoch.0, start, end);
        }
        Ok(())
    }

    pub(in crate::native::asynchronous) fn retire_cpu_publications(
        &self,
        epoch: ReplayEpoch,
        joined: Option<&JoinedVisibility>,
    ) -> Result<(), Error> {
        let mut writers = self.shared.sync.writers.lock()?;
        writers.healthy()?;
        if let Some(joined) = joined {
            if joined.epoch != epoch || writers.fault_checks.range(..=epoch.0).next().is_some() {
                return Err(Error::Argument);
            }
            if joined.prerequisite.is_some() {
                // The joined snapshot is not a release of the replay epoch.
                // Retire just this page's captured prerequisites, after the
                // checked payload and host results are already canonical.
                let ranges = writers
                    .accesses
                    .get(&joined.id)
                    .ok_or(Error::Argument)?
                    .ranges
                    .clone();
                writers.release_cpu_producer_ranges(joined.prerequisite, &ranges);
                writers.refresh_cpu_prerequisites();
            }
            // The live consumer will resume through normal visibility checks.
            // Its fulfilled request must not interrupt the next renderer.
            writers
                .accesses
                .get_mut(&joined.id)
                .ok_or(Error::Argument)?
                .visibility_attention = None;
        }
        writers.publications.release_epoch(epoch.0);
        if self.replay_in_flight() {
            let ready: Vec<_> = writers
                .accesses
                .iter()
                .filter(|(_, access)| access.visibility_attention == Some(false))
                .filter(|(_, access)| {
                    writers
                        .publications
                        .latest(writers.cpu_publication_dependencies(&access.ranges), None)
                        .is_none()
                })
                .map(|(&id, _)| id)
                .collect();
            if !ready.is_empty() {
                for id in ready {
                    writers.accesses.get_mut(&id).unwrap().visibility_attention = Some(true);
                }
                self.shared
                    .sync
                    .writers
                    .event_attention
                    .fetch_add(1, Ordering::Release);
            }
        }
        self.shared.sync.writers.released.notify_all();
        Ok(())
    }
}

impl Writers {
    fn release_cpu_producer_ranges(
        &mut self,
        prerequisite: Option<ReplayEpoch>,
        ranges: &[(u64, u64)],
    ) {
        if let Some(producer) = prerequisite {
            self.intervals.release_ranges_through(producer.0, ranges);
            self.destinations.release_ranges_through(producer.0, ranges);
            self.reserved_results
                .release_ranges_through(producer.0, ranges);
        }
    }

    fn refresh_cpu_prerequisites(&mut self) {
        for access in self
            .accesses
            .values_mut()
            .filter(|access| access.after.is_some())
        {
            access.after = self
                .intervals
                .latest(access.ranges.iter().copied(), None)
                .map(ReplayEpoch);
        }
    }
}
