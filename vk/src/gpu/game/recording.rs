//! One bounded mixed-operation recording, followed by one physical submission.
use super::{
    GameRenderer, Submitted,
    counter::query::Query,
    submission::{Release, Slot},
};
use crate::Error;
use ash::vk;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, atomic::Ordering};

/// Recorded commands are not a hardware submission or completion proof.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Recorded {
    owner: u64,
    generation: u64,
    ordinal: u64,
}

/// A successfully accepted hardware prefix covers its recording and all older
/// recordings from the same renderer. Failed recordings cannot be skipped.
#[derive(Clone, Copy, Debug)]
pub struct SubmittedBatch {
    submitted: Submitted,
    last: Recorded,
}
impl SubmittedBatch {
    pub fn submitted(self) -> Submitted {
        self.submitted
    }
    pub fn covers(self, recorded: Recorded) -> bool {
        recorded.owner == self.last.owner
            && (recorded.generation < self.last.generation
                || (recorded.generation == self.last.generation
                    && recorded.ordinal <= self.last.ordinal))
    }
}

pub(super) struct RecordingBatch {
    pub generation: u64,
    pub operations: u64,
    pub queries: Vec<Arc<Query>>,
    pub releases: Vec<Release>,
    pub buffers: HashSet<u64>,
    pub publications: HashMap<u64, super::buffer_publication::PublicationUse>,
}

impl GameRenderer {
    pub fn recorded(&self) -> Option<Recorded> {
        self.submissions
            .recording
            .as_ref()
            .filter(|batch| batch.operations != 0)
            .map(|batch| Recorded {
                owner: self.lifetime.owner,
                generation: batch.generation,
                ordinal: batch.operations,
            })
    }

    pub fn submitted_batch(&self) -> Option<SubmittedBatch> {
        self.submissions.last_batch
    }

    pub(super) fn recording_command(&mut self) -> Result<vk::CommandBuffer, Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if self.submissions.recording.is_some() {
            return Ok(self.command);
        }
        self.poll_completed()?;
        let command = if let Some(command) = self.submissions.free_commands.pop() {
            command
        } else {
            unsafe {
                self.logical.device.allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(self.logical.pool)
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                )
            }
            .map_err(|_| Error::Submit)?[0]
        };
        self.command = command;
        self.submissions.generation = self
            .submissions
            .generation
            .checked_add(1)
            .ok_or(Error::Phase)?;
        self.submissions.recording = Some(RecordingBatch {
            generation: self.submissions.generation,
            operations: 0,
            queries: Vec::new(),
            releases: Vec::new(),
            buffers: HashSet::new(),
            publications: HashMap::new(),
        });
        let result = unsafe {
            self.logical
                .device
                .reset_command_buffer(command, vk::CommandBufferResetFlags::empty())
                .and_then(|_| {
                    self.logical.device.begin_command_buffer(
                        command,
                        &vk::CommandBufferBeginInfo::default()
                            .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                    )
                })
        };
        if result.is_err() {
            self.lifetime.faulted.store(true, Ordering::Release);
            return Err(Error::Submit);
        }
        self.begin_frame_timestamp(command);
        Ok(command)
    }

    pub(super) fn record_operation(&mut self) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let batch = self.submissions.recording.as_mut().ok_or(Error::Phase)?;
        batch.operations = batch.operations.checked_add(1).ok_or(Error::Phase)?;
        Ok(())
    }

    /// End and submit the current recording without waiting for the device.
    /// The caller owns bounded replay/resource budgets and release boundaries.
    pub fn flush_recorded(&mut self) -> Result<Option<SubmittedBatch>, Error> {
        self.flush_recorded_sync(None, None)
    }

    pub(super) fn flush_recorded_sync(
        &mut self,
        acquire: Option<vk::Semaphore>,
        ready: Option<vk::Semaphore>,
    ) -> Result<Option<SubmittedBatch>, Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let Some(recorded) = self.recorded() else {
            if self.submissions.recording.is_some() {
                return Err(Error::Phase);
            }
            return Ok(None);
        };
        if self.counters_pending() {
            return Err(Error::Phase);
        }
        let prologue = match self.prepare_buffer_publications(recorded) {
            Ok(prologue) => prologue,
            Err(error) => {
                self.lifetime.faulted.store(true, Ordering::Release);
                return Err(error);
            }
        };
        if unsafe { self.logical.device.end_command_buffer(self.command) }.is_err() {
            self.lifetime.faulted.store(true, Ordering::Release);
            return Err(Error::Submit);
        }
        let value = self.timeline.value(0);
        let commands: Vec<_> = prologue
            .into_iter()
            .chain(std::iter::once(self.command))
            .collect();
        if let Err(error) = self.timeline.enqueue(
            &self.logical.device,
            self.logical.queue,
            &commands,
            value,
            acquire,
            ready,
        ) {
            self.lifetime.faulted.store(true, Ordering::Release);
            return Err(error);
        }
        let batch = self.submissions.recording.take().ok_or(Error::Phase)?;
        let submitted = self.accept_submission(value);
        let result = SubmittedBatch {
            submitted,
            last: recorded,
        };
        let published = batch
            .publications
            .values()
            .try_for_each(|use_| use_.source.submitted(result));
        if let Err(error) = published {
            self.lifetime.faulted.store(true, Ordering::Release);
            // Queue acceptance already happened. Retain the batch's
            // resources until device idle even on publication failure.
            self.submissions.recording = Some(batch);
            return Err(error);
        }
        for buffer in batch.buffers {
            if self.buffers.contains_key(&buffer) {
                self.submissions.buffer_uses.insert(buffer, submitted);
            }
        }
        self.submissions.slots.push_back(Slot {
            value,
            command: self.command,
            queries: batch.queries,
        });
        if let Some(command) = prologue {
            self.submissions.slots.push_back(Slot {
                value,
                command,
                queries: Vec::new(),
            });
        }
        self.submissions
            .releases
            .extend(batch.releases.into_iter().map(|release| (value, release)));
        self.submissions.last_batch = Some(result);
        Ok(Some(result))
    }
}
