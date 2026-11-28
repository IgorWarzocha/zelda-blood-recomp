//! Queue submission and hardware completion are deliberately separate states.
mod device;
mod images;
mod observation;
mod retirement;
mod sealed;
use super::GameRenderer;
use crate::Error;
use ash::vk;
pub(super) use device::DeviceLifetime;
pub use observation::CompletionWaiter;
pub(super) use sealed::Sealed;
pub use sealed::SealedBatch;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::Ordering;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[must_use = "queue acceptance is not physical completion"]
pub struct Submitted {
    owner: u64,
    value: u64,
}
impl Submitted {
    pub fn value(self) -> u64 {
        self.value
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Completed {
    owner: u64,
    value: u64,
}

impl Completed {
    pub fn covers(self, submitted: Submitted) -> bool {
        self.owner == submitted.owner && self.value >= submitted.value
    }
}

pub(super) type Release = Box<dyn FnOnce(&ash::Device) + Send>;
pub(super) struct Slot {
    pub value: u64,
    pub command: vk::CommandBuffer,
    pub queries: Vec<Arc<super::counter::query::Query>>,
    pub images: HashSet<vk::Image>,
}
pub(super) struct Submissions {
    accepted: u64,
    completed: u64,
    pub recording: Option<super::recording::RecordingBatch>,
    pub sealed: VecDeque<Sealed>,
    pub generation: u64,
    buffer_use_requests: u64,
    buffer_use_reused: u64,
    pub last_batch: Option<super::SubmittedBatch>,
    pub slots: VecDeque<Slot>,
    pub releases: VecDeque<(u64, Release)>,
    pub counter_scope: u64,
    pub buffer_uses: HashMap<u64, Submitted>,
    pub image_uses: HashMap<vk::Image, Submitted>,
    pub free_commands: Vec<vk::CommandBuffer>,
    pub free_queries: Vec<super::counter::Counters>,
    pub free_timestamps: Vec<vk::QueryPool>,
    pub trace_queries: Option<super::causal_trace::Queries>,
}
impl Default for Submissions {
    fn default() -> Self {
        Self {
            accepted: 0,
            completed: 0,
            recording: None,
            sealed: VecDeque::new(),
            generation: 0,
            buffer_use_requests: 0,
            buffer_use_reused: 0,
            last_batch: None,
            slots: VecDeque::new(),
            releases: VecDeque::new(),
            counter_scope: 0,
            buffer_uses: HashMap::new(),
            image_uses: HashMap::new(),
            free_commands: Vec::new(),
            free_queries: Vec::new(),
            free_timestamps: Vec::new(),
            trace_queries: None,
        }
    }
}

impl Submissions {
    pub(super) fn progress_values(&self) -> (u64, u64) {
        (self.accepted, self.completed)
    }
}

impl GameRenderer {
    pub fn completion_waiter(&self) -> CompletionWaiter {
        CompletionWaiter {
            lifetime: self.lifetime.clone(),
        }
    }

    pub(super) fn is_faulted(&self) -> bool {
        self.lifetime.faulted.load(Ordering::Acquire)
    }
    pub(super) fn note_buffer_uses(&mut self, buffers: impl IntoIterator<Item = u64>) {
        if let Some(batch) = self.submissions.recording.as_mut() {
            for id in buffers {
                let Some(buffer) = self
                    .buffers
                    .get_mut(&id)
                    .or_else(|| self.cached_copy_sources.get_mut(&id))
                else {
                    batch.buffers.insert(id);
                    continue;
                };
                super::super::buffer::address_ledger::used(
                    buffer,
                    id,
                    self.lifetime.owner,
                    batch.generation,
                );
                let identity = (self.lifetime.owner, batch.generation, id);
                self.submissions.buffer_use_requests += 1;
                if buffer.recorded_use == Some(identity) {
                    self.submissions.buffer_use_reused += 1;
                } else {
                    batch.buffers.insert(id);
                    if let Some(source) = self.buffer_publications.get(&id) {
                        batch.publications.entry(id).or_insert_with(|| {
                            super::buffer_publication::PublicationUse {
                                buffer: buffer.buffer,
                                size: buffer.size,
                                imported: buffer.is_imported(),
                                source: source.clone(),
                            }
                        });
                    }
                    buffer.recorded_use = Some(identity);
                }
                if self.submissions.buffer_use_requests.is_power_of_two() {
                    eprintln!(
                        "vk: recording buffer membership requests={} reused={}; exact physical buffer, renderer, body and logical ID; current ranges, residency and publication touches retained",
                        self.submissions.buffer_use_requests, self.submissions.buffer_use_reused,
                    );
                }
            }
        }
    }
    pub fn recording_uses_buffer(&self, id: u64) -> bool {
        self.submissions
            .recording
            .as_ref()
            .is_some_and(|batch| batch.buffers.contains(&id))
            || self
                .submissions
                .sealed
                .iter()
                .any(|sealed| sealed.batch.buffers.contains(&id))
    }
    pub(super) fn note_buffer_ranges(
        &mut self,
        ranges: impl IntoIterator<Item = (u64, u64, u64)>,
    ) -> Result<(), Error> {
        for (id, offset, size) in ranges {
            let buffer = self.copy_read_buffer(id).ok_or(Error::Missing)?;
            let remaining = buffer.size.checked_sub(offset).ok_or(Error::Memory)?;
            let size = if size == vk::WHOLE_SIZE {
                remaining
            } else {
                size
            };
            if buffer.is_cached_copy_source() {
                if size > remaining {
                    return Err(Error::Memory);
                }
                self.note_buffer_uses([id]);
                continue;
            }
            self.ensure_buffer_resident(id, offset, size)?;
            if let Some(source) = self.buffer_publications.get(&id) {
                source.touch(offset, size)?;
            }
            self.note_buffer_uses([id]);
        }
        Ok(())
    }
    pub(super) fn forget_buffer_use(&mut self, id: u64) {
        self.submissions.buffer_uses.remove(&id);
    }
    pub(super) fn buffer_in_flight(&self, id: u64) -> bool {
        self.recording_uses_buffer(id)
            || self
                .submissions
                .buffer_uses
                .get(&id)
                .is_some_and(|token| token.value > self.submissions.completed)
    }
    pub fn submitted(&self) -> Option<Submitted> {
        (self.submissions.accepted != 0).then_some(Submitted {
            owner: self.lifetime.owner,
            value: self.submissions.accepted,
        })
    }

    /// Nonblocking hardware observation, followed by safe resource reclamation.
    pub fn poll_completed(&mut self) -> Result<Option<Completed>, Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let result = self
            .observe_completed()
            .and_then(|value| self.retire_submissions(value))
            .map_err(|error| self.lifetime.check_device_faults().err().unwrap_or(error));
        if result.is_err() {
            self.lifetime
                .faulted
                .store(true, std::sync::atomic::Ordering::Release);
        }
        result?;
        self.lifetime.poll_sparse_retirement()?;
        Ok((self.submissions.completed != 0).then_some(Completed {
            owner: self.lifetime.owner,
            value: self.submissions.completed,
        }))
    }

    pub fn wait_submitted(&mut self, submitted: Submitted) -> Result<Completed, Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if submitted.owner != self.lifetime.owner || submitted.value > self.submissions.accepted {
            return Err(Error::Phase);
        }
        self.completion_waiter().wait(submitted)?;
        self.poll_completed()?
            .filter(|done| done.covers(submitted))
            .ok_or(Error::Fence)
    }

    pub(super) fn wait_last_submission(&mut self) -> Result<(), Error> {
        self.flush_recorded("wait-last-submission")?;
        if let Some(submitted) = self.submitted() {
            self.wait_submitted(submitted)?;
        }
        Ok(())
    }

    pub(super) fn defer_release(&mut self, release: impl FnOnce(&ash::Device) + Send + 'static) {
        // A failed submit/wait can leave resources referenced. Never reclaim
        // on an error path, even if the last successful prefix is complete.
        if let Some(batch) = self.submissions.recording.as_mut() {
            batch.releases.push(Box::new(release));
        } else if let Some(sealed) = self.submissions.sealed.back_mut() {
            sealed.batch.releases.push(Box::new(release));
        } else if !self.is_faulted() && self.submissions.accepted <= self.submissions.completed {
            release(&self.logical.device);
        } else {
            self.submissions
                .releases
                .push_back((self.submissions.accepted, Box::new(release)));
        }
    }

    pub(super) fn defer_buffer_release(
        &mut self,
        id: u64,
        release: impl FnOnce(&ash::Device) + Send + 'static,
    ) -> Result<(), Error> {
        if self.is_faulted()
            || self
                .submissions
                .recording
                .as_ref()
                .is_some_and(|batch| batch.buffers.contains(&id))
        {
            self.defer_release(release);
            return Ok(());
        }
        let release = match self.defer_sealed_buffer_release(id, Box::new(release)) {
            Ok(()) => return Ok(()),
            Err(release) => release,
        };
        let last = self.submissions.buffer_uses.get(&id).copied();
        if last.is_some_and(|last| last.value > self.submissions.completed) {
            // Reclaim an older finished resource without making unrelated
            // current recording work its new lifetime consumer. Never wait.
            if let Err(error) = self.poll_completed() {
                self.defer_release(release);
                return Err(error);
            }
        }
        if let Some(last) = last.filter(|last| last.value > self.submissions.completed) {
            let at = self
                .submissions
                .releases
                .iter()
                .position(|(value, _)| *value > last.value)
                .unwrap_or(self.submissions.releases.len());
            self.submissions.releases.insert(at, (last.value, release));
        } else {
            release(&self.logical.device);
        }
        Ok(())
    }

    pub(super) fn accept_submission(&mut self, value: u64) -> Submitted {
        self.submissions.accepted = value;
        self.lifetime.accepted.store(value, Ordering::Release);
        Submitted {
            owner: self.lifetime.owner,
            value,
        }
    }
}
