//! Pending canonical writers are not completed write/version history. Each
//! recording loan publishes destinations before GPU use; independent physical
//! and canonical completion releases only that epoch's ownership.
use crate::native::DeviceSession;
mod aliases;
mod buffer_owners;
mod capture;
mod cpu;
mod event_attention;
mod intervals;
mod publication;
mod release;
mod sampled_receipt;
mod suffix;
mod timestamp_words;
mod visibility;

use super::*;
use crate::native::virtual_pool::Span;
pub use cpu::{CpuAccess, CpuAccessReservations};
use std::sync::{Arc, MutexGuard};
pub(super) use suffix::WriteIndex;
pub(super) use visibility::CpuPublication;
pub(in crate::native) use visibility::JoinedVisibility;

pub(super) enum WriteReservations<'a> {
    Direct(&'a [(u64, u64)]),
    Suffix(suffix::WriteSuffix),
}

pub(super) struct Coordinator {
    state: Mutex<Writers>,
    failure: Arc<std::sync::OnceLock<Error>>,
    buffer_owners: Mutex<buffer_owners::BufferOwners>,
    released: release::Release,
    cpu_publication: std::sync::atomic::AtomicU64,
    event_attention: std::sync::atomic::AtomicU64,
    has_counter_producers: std::sync::atomic::AtomicBool,
    compiler_cancel: Arc<std::sync::atomic::AtomicBool>,
}

impl Default for Coordinator {
    fn default() -> Self {
        let failure = Arc::new(std::sync::OnceLock::new());
        Self {
            state: Mutex::new(Writers {
                failure: failure.clone(),
                intervals: intervals::pending::Pending::new("intervals"),
                destinations: intervals::pending::Pending::new("destinations"),
                reserved_results: intervals::pending::Pending::new("reserved_results"),
                interval_observation: (std::env::var_os("ZELDA_WRITER_INTERVAL_PROFILE")
                    .as_deref()
                    == Some(std::ffi::OsStr::new("1")))
                .then_some((0, 0)),
                mapped_admission_observation: (std::env::var_os("ZELDA_MAPPED_ADMISSION_PROFILE")
                    .as_deref()
                    == Some(std::ffi::OsStr::new("1")))
                .then_some((0, 0, 0)),
                ..Default::default()
            }),
            failure,
            buffer_owners: Default::default(),
            released: Default::default(),
            cpu_publication: Default::default(),
            event_attention: Default::default(),
            has_counter_producers: Default::default(),
            compiler_cancel: Default::default(),
        }
    }
}

struct Access {
    ranges: Vec<(u64, u64)>,
    after: Option<ReplayEpoch>,
    // None until requested; Some(false) is blocked on canonical publication.
    // Some(true) has already notified recording to yield at a boundary.
    visibility_attention: Option<bool>,
    prefix_visibility: PrefixVisibility,
    consumer_alive: bool,
    publication_retentions: u32,
}

#[derive(Clone, Copy)]
enum PrefixVisibility {
    None,
    Copy,
    NativeFault,
}

impl Coordinator {
    fn lock(&self) -> Result<MutexGuard<'_, Writers>, Error> {
        self.state.lock().map_err(|_| poisoned())
    }

    /// A retained clean reservation needs no new ownership transaction, but
    /// must still observe a later first failure or poisoned metadata owner.
    fn healthy(&self) -> Result<(), Error> {
        if self.state.is_poisoned() {
            return Err(poisoned());
        }
        if let Some(error) = self.failure.get() {
            return Err(error.clone());
        }
        Ok(())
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
    image_readers: crate::native::source_receipt::Backings,
    buffer_readers: crate::native::source_receipt::Backings,
    next_epoch: u64,
    active: Option<ReplayEpoch>,
    active_fault_limit: Option<ReplayEpoch>,
    completed: u64,
    completed_visibility: BTreeSet<u64>,
    counter_producers: Vec<(ReplayEpoch, Vec<Span>)>,
    counter_index: aliases::AliasIntervals,
    timestamp_words: timestamp_words::Words,
    // Fault verdicts are physical checks, not canonical/frontier completion.
    // Internal yielded prefixes can validate these before a later CPU release.
    fault_checks: std::collections::BTreeMap<u64, u64>,
    failure: Arc<std::sync::OnceLock<Error>>,
    intervals: intervals::pending::Pending,
    interval_observation: Option<(u64, u64)>,
    mapped_admission_observation: Option<(u64, u64, u64)>,
    // Actual GPU byte destinations differ from page-rounded PTE admission.
    destinations: intervals::pending::Pending,
    // Future host-published event/counter/present results still exclude CPU
    // access, but cannot make an atomic event wait skip its current value.
    reserved_results: intervals::pending::Pending,
    publications: aliases::Publications,
    accesses: HashMap<u64, Access>,
    canonical_reads: HashMap<u64, (u64, u64)>,
    parked_event_waits: HashMap<u64, crate::record::WaitEvent>,
    // Resident ownership survives renderer loans and released epochs.
    // Texture serials key owner ranges independently of replay epoch lifetime.
    resident_textures: intervals::Intervals,
    next_access: u64,
}

impl Writers {
    fn healthy(&self) -> Result<(), Error> {
        if let Some(error) = self.failure.get() {
            return Err(error.clone());
        }
        Ok(())
    }

    fn cpu_conflict(&self, epoch: ReplayEpoch, ranges: &[(u64, u64)]) -> bool {
        self.cpu_conflict_with(epoch, |cpu| ranges.iter().any(|&gpu| overlaps(cpu, gpu)))
    }

    fn cpu_conflict_with(
        &self,
        epoch: ReplayEpoch,
        mut overlaps_write: impl FnMut((u64, u64)) -> bool,
    ) -> bool {
        self.accesses.values().any(|access| {
            // A CPU reservation waiting for THIS epoch cannot block its own
            // prerequisite. Completion activates it before a newer overlapping
            // writer may pass publication and access the actual bytes.
            access.after != Some(epoch) && access.ranges.iter().copied().any(&mut overlaps_write)
        })
    }

    fn insert(&mut self, epoch: ReplayEpoch, start: u64, end: u64) {
        self.image_readers
            .invalidate_cpu(start, end.saturating_sub(start));
        let contained = self.intervals.insert(epoch.0, start, end);
        if let Some((total, hits)) = &mut self.interval_observation {
            *total += 1;
            *hits += u64::from(contained);
            if *total >= 4096 && total.is_power_of_two() {
                eprintln!("nvn: canonical writer intervals total={total} contained={hits}");
            }
        }
    }
}

impl DeviceSession {
    /// Cached diagnostics only. Contention is unknown, not a reason to block
    /// replay or a substitute for canonical/fault admission.
    pub(in crate::native) fn observed_canonical_progress(
        &self,
    ) -> Option<(u64, Option<ReplayEpoch>, bool)> {
        self.shared
            .sync
            .writers
            .state
            .try_lock()
            .ok()
            .map(|state| (state.completed, state.active, state.failure.get().is_some()))
    }
    pub(in crate::native) fn record_fault_checks(&self, count: u64) -> Result<(), Error> {
        let mut writers = self.shared.sync.writers.lock()?;
        writers.healthy()?;
        let epoch = writers.active.ok_or(Error::Argument)?;
        let pending = writers.fault_checks.entry(epoch.0).or_default();
        *pending = pending.checked_add(count).ok_or(Error::Argument)?;
        Ok(())
    }

    pub(in crate::native) fn complete_fault_checks(
        &self,
        epoch: ReplayEpoch,
        count: u64,
    ) -> Result<(), Error> {
        if count == 0 {
            return self.ensure_replay_healthy();
        }
        let mut writers = self.shared.sync.writers.lock()?;
        writers.healthy()?;
        let pending = writers
            .fault_checks
            .get_mut(&epoch.0)
            .ok_or(Error::Argument)?;
        *pending = pending.checked_sub(count).ok_or(Error::Argument)?;
        if *pending == 0 {
            writers.fault_checks.remove(&epoch.0);
        }
        self.shared.sync.writers.released.notify_all();
        Ok(())
    }

    pub(in crate::native) fn pending_fault_epoch(&self) -> Result<Option<ReplayEpoch>, Error> {
        let writers = self.shared.sync.writers.lock()?;
        writers.healthy()?;
        Ok(writers
            .fault_checks
            .last_key_value()
            .map(|(&epoch, _)| ReplayEpoch(epoch)))
    }

    pub(in crate::native) fn fault_checks_done_through(
        &self,
        epoch: Option<ReplayEpoch>,
    ) -> Result<bool, Error> {
        let writers = self.shared.sync.writers.lock()?;
        writers.healthy()?;
        Ok(epoch.is_none_or(|epoch| writers.fault_checks.range(..=epoch.0).next().is_none()))
    }

    /// A synchronous canonical consumer checks its own recorded tickets and
    /// waits only for older fault verdicts. Waiting for canonical epochs here
    /// would deadlock on internal prefixes that this loan still needs to seal.
    pub(in crate::native) fn wait_previous_fault_checks(&self) -> Result<(), Error> {
        let coordinator = &self.shared.sync.writers;
        let mut writers = coordinator.lock()?;
        loop {
            writers.healthy()?;
            if !writers.fault_checks.keys().any(|&epoch| {
                Some(ReplayEpoch(epoch)) != writers.active
                    && writers
                        .active_fault_limit
                        .is_none_or(|limit| epoch <= limit.0)
            }) {
                return Ok(());
            }
            writers = coordinator.released.wait(writers).map_err(|_| poisoned())?;
        }
    }

    pub(in crate::native) fn canonical_epoch_done(
        &self,
        epoch: ReplayEpoch,
    ) -> Result<bool, Error> {
        let writers = self.shared.sync.writers.lock()?;
        writers.healthy()?;
        Ok(writers.completed >= epoch.0)
    }

    pub(in crate::native) fn active_replay_epoch(&self) -> Result<ReplayEpoch, Error> {
        self.shared
            .sync
            .writers
            .lock()?
            .active
            .ok_or(Error::Argument)
    }

    pub(in crate::native) fn ensure_replay_healthy(&self) -> Result<(), Error> {
        // This gate observes only poison and the shared first-failure latch.
        // Ownership and completion queries acquire their own metadata loans.
        self.shared.sync.writers.healthy()
    }

    pub(in crate::native) fn compiler_cancellation(&self) -> Arc<std::sync::atomic::AtomicBool> {
        self.shared.sync.writers.compiler_cancel.clone()
    }

    pub(super) fn cancel_compilation(&self) {
        self.compiler_cancellation()
            .store(true, std::sync::atomic::Ordering::Release);
    }
}
impl Runtime {
    pub(super) fn latest_replay_epoch(&self) -> Result<ReplayEpoch, Error> {
        let writers = self.shared.sync.writers.lock()?;
        writers.healthy()?;
        Ok(ReplayEpoch(writers.next_epoch))
    }

    pub(super) fn begin_pending_writes(
        &self,
        intervals: &[(u64, u64)],
    ) -> Result<Option<ReplayEpoch>, Error> {
        self.begin_replay_pending_writes(WriteReservations::Direct(intervals))
    }
}
impl DeviceSession {
    pub(super) fn begin_replay_pending_writes(
        &self,
        reservations: WriteReservations<'_>,
    ) -> Result<Option<ReplayEpoch>, Error> {
        let mut writers = self.shared.sync.writers.lock()?;
        writers.healthy()?;
        if writers.active.is_some() {
            return Err(Error::Unsupported(
                "previous GPU writer loan remains active".into(),
            ));
        }
        let epoch = ReplayEpoch(writers.next_epoch.checked_add(1).ok_or(Error::Argument)?);
        // A batch reserves each epoch only when that job actually starts.
        // A conflicting CPU owner parks the job without consuming an epoch.
        let conflict = match &reservations {
            WriteReservations::Direct(ranges) => {
                writers.cpu_conflict(epoch, ranges) || writers.canonical_read_conflict(ranges)
            }
            WriteReservations::Suffix(suffix) => {
                writers.cpu_conflict_with(epoch, |cpu| suffix.overlaps(cpu))
                    || writers
                        .canonical_reads
                        .values()
                        .any(|&read| suffix.overlaps(read))
            }
        };
        if conflict {
            return Ok(None);
        }
        writers.next_epoch = epoch.0;
        writers.active = Some(epoch);
        writers.active_fault_limit = None;
        writers.destinations.begin(epoch.0);
        match reservations {
            WriteReservations::Direct(ranges) => {
                writers.intervals.begin(epoch.0);
                for &(start, end) in ranges {
                    writers.insert(epoch, start, end);
                    writers.reserved_results.insert(epoch.0, start, end);
                }
            }
            WriteReservations::Suffix(suffix) => {
                writers.intervals.adopt(epoch.0, suffix.clone());
                writers.reserved_results.adopt(epoch.0, suffix);
            }
        }
        Ok(Some(epoch))
    }
}
impl Runtime {
    /// Retire checked epoch operations, not native CPU page guards. Guarded
    /// resident bytes can outlive this frontier; their actual CPU consumer
    /// must still publish every overlapping owner before releasing its PTE.
    pub(super) fn complete_pending_writes_through(&self, epoch: ReplayEpoch) -> Result<(), Error> {
        let mut writers = self.shared.sync.writers.lock()?;
        writers.healthy()?;
        if writers.active.is_some_and(|active| active.0 <= epoch.0) {
            return Err(Error::Argument);
        }
        if writers.fault_checks.range(..=epoch.0).next().is_some() {
            return Err(Error::Unsupported(
                "canonical release precedes GPU fault validation".into(),
            ));
        }
        writers.intervals.release_through(epoch.0);
        writers.destinations.release_through(epoch.0);
        writers.reserved_results.release_through(epoch.0);
        let retired = writers
            .counter_producers
            .partition_point(|(producer, _)| producer.0 <= epoch.0);
        // The diagnostic report vectors preserve per-report order; their
        // production is append-only by active replay epoch.
        let Writers {
            counter_producers,
            counter_index,
            ..
        } = &mut *writers;
        let mut released = None;
        for (epoch, _) in counter_producers.drain(..retired) {
            if released != Some(epoch) {
                counter_index.release_epoch(epoch.0);
                released = Some(epoch);
            }
        }
        if retired != 0 && counter_producers.is_empty() {
            self.shared
                .sync
                .writers
                .has_counter_producers
                .store(false, std::sync::atomic::Ordering::Release);
        }
        writers.completed = writers.completed.max(epoch.0);
        let completed = writers.completed;
        writers
            .completed_visibility
            .retain(|epoch| *epoch > completed);
        loop {
            let next = writers.completed + 1;
            if !writers.completed_visibility.remove(&next) {
                break;
            }
            writers.completed = next;
        }
        for access in writers.accesses.values_mut() {
            if access.after.is_some_and(|producer| producer.0 <= epoch.0) {
                access.after = None;
            }
        }
        self.shared.sync.writers.released.notify_all();
        Ok(())
    }
}
impl DeviceSession {
    /// Returning the renderer is not physical completion. Keep the published
    /// intervals until the independent completion worker has canonical proof.
    pub(super) fn finish_recording_writes(&self, epoch: ReplayEpoch) -> Result<(), Error> {
        let mut writers = self.shared.sync.writers.lock()?;
        writers.healthy()?;
        if writers.active != Some(epoch) {
            return Err(Error::Argument);
        }
        writers.active = None;
        writers.active_fault_limit = None;
        writers.timestamp_words.clear();
        Ok(())
    }

    pub(super) fn fault_pending_writes(&self, error: Error) {
        if let Ok(writers) = self.shared.sync.writers.state.lock() {
            // Publish the original typed cause BEFORE waking another worker.
            // A later observer must not relabel a guest guard miss as device loss.
            let _ = writers.failure.set(error);
        }
        self.cancel_compilation();
        self.shared.sync.writers.released.notify_all();
    }
}
