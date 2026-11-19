//! CPU visibility seals its prefix and returns the renderer. Hardware wait and
//! canonical apply belong to the completion worker, so replay can continue.
use super::super::{CpuAccess, Error, ReplayEpoch, Runtime};
use super::{CpuVisibilityAdmission, CpuVisibilityRelease, Scope, VisibilityWork, release_guards};

pub(in crate::native::asynchronous) struct CpuVisibilityFollowup {
    pub epoch: ReplayEpoch,
    pub guards: Vec<(::memory::CpuGuard, u64, u64)>,
    pub textures: crate::native::replay::VisibilityTextures,
    pub published: bool,
}

impl VisibilityWork {
    pub(super) fn stage_cpu_ranges(&mut self, ranges: &[(u64, u64)]) -> Result<(), Error> {
        // Hosts without native guards cannot leave mutable imported backing
        // behind a deferred publication boundary.
        self.runtime.defer_canonical_publication = self.cpu_publication.is_some();
        self.runtime.wait_previous_fault_checks()?;
        self.runtime.materialize_native_buffer_visibility(ranges)?;
        for &(address, size) in ranges {
            self.runtime.materialize_cpu_textures(address, size)?;
        }
        if !self.runtime.defer_canonical_publication {
            return Ok(());
        }
        let mut renderer = self.runtime.renderer.take().ok_or(Error::Argument)?;
        let taken = renderer.take_deferred_prefix(&self.runtime);
        self.runtime.renderer = Some(renderer);
        let (parts, textures) = taken?;
        self.textures = textures;
        self.deferred = parts;
        Ok(())
    }

    pub(super) fn release_deferred(&mut self) -> Result<(), Error> {
        let mut renderer = self.runtime.renderer.take().ok_or(Error::Argument)?;
        let retired = renderer.retire_visibility_textures(&self.runtime, &mut self.textures);
        self.runtime.renderer = Some(renderer);
        retired?;
        release_guards(&self.guards)
    }
}

impl Runtime {
    pub(super) fn poll_deferred_cpu_visibility(
        &mut self,
        access: &CpuAccess,
    ) -> Result<Option<CpuVisibilityAdmission>, Error> {
        let Some(followup) = self.asynchronous.cpu_visibility_followup.get(&access.id()) else {
            return Ok(None);
        };
        if !followup.published {
            return Ok(Some(CpuVisibilityAdmission::Busy));
        }
        if followup.textures.is_empty() {
            let followup = self
                .asynchronous
                .cpu_visibility_followup
                .remove(&access.id())
                .ok_or(Error::Argument)?;
            self.asynchronous.reclamation_generation =
                self.asynchronous.reclamation_generation.wrapping_add(1);
            platform::frame_trace::event(
                "cpu_visibility_release",
                format_args!(
                    "access={} route=published-buffer pages={}",
                    access.id(),
                    followup.guards.len()
                ),
            );
            return Ok(Some(CpuVisibilityAdmission::Release(CpuVisibilityRelease(
                followup.guards,
            ))));
        }
        if self.replay_in_flight() || self.renderer.is_none() {
            return Ok(Some(CpuVisibilityAdmission::Busy));
        }
        let followup = self
            .asynchronous
            .cpu_visibility_followup
            .remove(&access.id())
            .ok_or(Error::Argument)?;
        let mut runtime = self.replay_facade();
        runtime.canonical_completion = true;
        runtime.renderer = self.renderer.take();
        self.asynchronous.in_flight = Some(followup.epoch);
        Ok(Some(CpuVisibilityAdmission::Work(VisibilityWork {
            runtime,
            epoch: followup.epoch,
            scope: Scope::CpuRanges(Vec::new()),
            access: None,
            cpu_publication: None,
            guards: followup.guards,
            deferred: None,
            textures: followup.textures,
            release_only: true,
            access_id: access.id(),
        })))
    }

    pub(super) fn enqueue_deferred_cpu_visibility(
        &mut self,
        work: &mut VisibilityWork,
        parts: crate::native::replay::SubmittedReplayParts,
    ) -> Result<(), Error> {
        if work.access_id == 0
            || self
                .asynchronous
                .cpu_visibility_followup
                .contains_key(&work.access_id)
        {
            return Err(Error::Argument);
        }
        let publication = work.cpu_publication.as_ref().ok_or(Error::Argument)?;
        self.register_cpu_visibility_dependencies(work.epoch, publication)?;
        let crate::native::replay::SubmittedReplayParts {
            token,
            waiter,
            publications,
            faults,
            counters,
            events,
            canonical: _,
            joined_visibility,
        } = parts;
        if joined_visibility.is_some() {
            return Err(Error::Argument);
        }
        let retained_bytes = publications
            .iter()
            .map(|write| write.retained_bytes())
            .chain(faults.iter().map(|fault| fault.retained_bytes()))
            .fold(0, u64::saturating_add);
        self.asynchronous.submitted_bytes = self
            .asynchronous
            .submitted_bytes
            .saturating_add(retained_bytes);
        self.asynchronous
            .submitted
            .push_back(super::super::completion::SubmittedReplay {
                epoch: work.epoch,
                source_ticket: work.epoch.0,
                job: None,
                present: false,
                token,
                waiter,
                publications,
                faults,
                counters,
                events,
                presentation: None,
                retained_bytes,
                canonical: true,
                cpu_publication: work.cpu_publication.take(),
                followup_access: Some(work.access_id),
                joined_visibility: None,
            });
        self.asynchronous.cpu_visibility_followup.insert(
            work.access_id,
            CpuVisibilityFollowup {
                epoch: work.epoch,
                guards: std::mem::take(&mut work.guards),
                textures: std::mem::take(&mut work.textures),
                published: false,
            },
        );
        note_deferred_visibility();
        Ok(())
    }
}

fn note_deferred_visibility() {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static DEFERRED: AtomicU64 = AtomicU64::new(0);
    let count = DEFERRED.fetch_add(1, Relaxed) + 1;
    if count.is_power_of_two() {
        eprintln!(
            "nvn: CPU visibility prefixes deferred={count}; completion worker waits and publishes, renderer returned for replay"
        );
    }
}
