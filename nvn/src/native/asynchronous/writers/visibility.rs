//! CPU publication retires exact bytes while unrelated epochs remain pending.
use super::*;
mod lease;

#[derive(Clone)]
pub(in crate::native::asynchronous) struct CpuPublication {
    id: u64,
    prerequisite: Option<ReplayEpoch>,
    fault_prerequisite: Option<ReplayEpoch>,
    ranges: Vec<(u64, u64)>,
    lease: Option<Arc<lease::PublicationLease>>,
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

impl Runtime {
    pub(in crate::native::asynchronous) fn clear_cpu_visibility_request(
        &self,
        access: &CpuAccess,
    ) -> Result<(), Error> {
        if !Arc::ptr_eq(&self.asynchronous.writers, &access.coordinator) {
            return Err(Error::Argument);
        }
        let mut writers = access.coordinator.lock()?;
        writers.healthy()?;
        writers
            .accesses
            .get_mut(&access.id)
            .ok_or(Error::Argument)?
            .visibility_requested = false;
        Ok(())
    }

    pub(in crate::native::asynchronous) fn request_cpu_visibility(
        &self,
        access: &CpuAccess,
    ) -> Result<Option<CpuPublication>, Error> {
        if !Arc::ptr_eq(&self.asynchronous.writers, &access.coordinator) {
            return Err(Error::Argument);
        }
        let mut writers = access.coordinator.lock()?;
        writers.healthy()?;
        let reservation = writers
            .accesses
            .get_mut(&access.id)
            .ok_or(Error::Argument)?;
        reservation.visibility_requested = true;
        let ranges = reservation.ranges.clone();
        let dependencies = writers.cpu_publication_dependencies(&ranges);
        // An immutable older CPU copy must publish before this new snapshot;
        // otherwise its later application could overwrite the newer bytes.
        if writers
            .publications
            .latest(dependencies.iter().copied(), None)
            .is_some()
        {
            return Ok(None);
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
        }))
    }

    pub(in crate::native::asynchronous) fn cpu_visibility_waiting_for_renderer(
        &self,
    ) -> Result<bool, Error> {
        let writers = self.asynchronous.writers.lock()?;
        writers.healthy()?;
        Ok(writers.accesses.values().any(|access| {
            access.visibility_requested
                && writers
                    .publications
                    .latest(writers.cpu_publication_dependencies(&access.ranges), None)
                    .is_none()
        }))
    }

    pub(in crate::native::asynchronous) fn begin_cpu_publication(
        &self,
        epoch: ReplayEpoch,
        publication: &mut CpuPublication,
    ) -> Result<(), Error> {
        let mut writers = self.asynchronous.writers.lock()?;
        writers.healthy()?;
        if publication.lease.is_some() {
            return Err(Error::Argument);
        }
        publication.lease = Some(lease::PublicationLease::acquire(
            &self.asynchronous.writers,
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
        let mut writers = self.asynchronous.writers.lock()?;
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
        if let Some(producer) = publication.prerequisite {
            writers
                .intervals
                .release_ranges_through(producer.0, &publication.ranges);
            writers
                .destinations
                .release_ranges_through(producer.0, &publication.ranges);
            writers
                .reserved_results
                .release_ranges_through(producer.0, &publication.ranges);
        }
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
        let refreshed: Vec<_> = writers
            .accesses
            .iter()
            .filter(|(_, access)| access.after.is_some())
            .map(|(&id, access)| {
                (
                    id,
                    writers
                        .intervals
                        .latest(access.ranges.iter().copied(), None)
                        .map(ReplayEpoch),
                )
            })
            .collect();
        for (id, after) in refreshed {
            writers.accesses.get_mut(&id).unwrap().after = after;
        }
        let access = writers
            .accesses
            .get_mut(&publication.id)
            .ok_or(Error::Argument)?;
        if access.after.is_some() {
            return Err(Error::Unsupported(
                "CPU visibility left an unpublished producer".into(),
            ));
        }
        access.visibility_requested = false;
        self.asynchronous.writers.released.notify_all();
        Ok(())
    }

    pub(in crate::native::asynchronous) fn register_cpu_visibility_dependencies(
        &self,
        epoch: ReplayEpoch,
        publication: &CpuPublication,
    ) -> Result<(), Error> {
        let dependencies = {
            let writers = self.asynchronous.writers.lock()?;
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
        let mut writers = self.asynchronous.writers.lock()?;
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
    ) -> Result<(), Error> {
        let mut writers = self.asynchronous.writers.lock()?;
        writers.healthy()?;
        writers.publications.release_epoch(epoch.0);
        self.asynchronous.writers.released.notify_all();
        Ok(())
    }
}
