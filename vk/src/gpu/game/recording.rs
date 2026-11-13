//! One bounded mixed-operation recording, followed by one physical submission.
use super::{
    GameRenderer, Submitted,
    counter::query::Query,
    submission::{Release, Slot},
};
use crate::Error;
use ash::vk;
use ash::vk::Handle;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, atomic::Ordering};

/// Recorded commands are not a hardware submission or completion proof.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Recorded {
    owner: u64,
    generation: u64,
    ordinal: u64,
    command_buffer: u64,
}
impl Recorded {
    pub fn command_buffer(self) -> u64 {
        self.command_buffer
    }

    /// Actual recorded GPU operations in this body, not guest command count.
    pub fn operations(self) -> u64 {
        self.ordinal
    }
}

/// A successfully accepted hardware prefix covers its recording and all older
/// recordings from the same renderer. Failed recordings cannot be skipped.
#[derive(Clone, Copy, Debug)]
pub struct SubmittedBatch {
    submitted: Submitted,
    last: Recorded,
    prologue: Option<u64>,
}
impl SubmittedBatch {
    pub fn submitted(self) -> Submitted {
        self.submitted
    }
    /// Actual body and optional publication prologue accepted by this submit.
    pub fn command_buffers(self) -> (u64, Option<u64>) {
        (self.last.command_buffer, self.prologue)
    }
    pub fn covers(self, recorded: Recorded) -> bool {
        recorded.owner == self.last.owner
            && (recorded.generation < self.last.generation
                || (recorded.generation == self.last.generation
                    && recorded.command_buffer == self.last.command_buffer
                    && recorded.ordinal <= self.last.ordinal))
    }
}

pub(super) struct RecordingBatch {
    pub command: vk::CommandBuffer,
    pub generation: u64,
    pub operations: u64,
    pub queries: Vec<Arc<Query>>,
    pub releases: Vec<Release>,
    pub buffers: HashSet<u64>,
    pub publications: HashMap<u64, super::buffer_publication::PublicationUse>,
    pub upload_pages: Vec<super::upload_arena::Page>,
    pub rendering: Option<super::rendering_scope::Scope>,
    pub readbacks: super::buffer_readback::DeferredReadbacks,
}

impl GameRenderer {
    /// Cached diagnostic value only: not a Completed proof or a fresh poll.
    pub fn observed_completion_value(&self) -> u64 {
        self.submissions.progress_values().1
    }

    pub(super) fn acquire_command_buffer(&mut self) -> Result<vk::CommandBuffer, Error> {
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
        if self
            .submissions
            .recording
            .as_ref()
            .is_some_and(|batch| batch.command == command)
            || self
                .submissions
                .slots
                .iter()
                .any(|slot| slot.command == command)
            || self.submissions.free_commands.contains(&command)
        {
            eprintln!(
                "vk: command buffer ownership collision before reset: command={command:?} recording={:?} submitted_slots={} free_slots={}",
                self.submissions
                    .recording
                    .as_ref()
                    .map(|batch| (batch.generation, batch.command)),
                self.submissions.slots.len(),
                self.submissions.free_commands.len()
            );
            self.lifetime.faulted.store(true, Ordering::Release);
            return Err(Error::Phase);
        }
        Ok(command)
    }

    pub fn recorded(&self) -> Option<Recorded> {
        self.submissions
            .recording
            .as_ref()
            .filter(|batch| batch.operations != 0)
            .map(|batch| Recorded {
                owner: self.lifetime.owner,
                generation: batch.generation,
                ordinal: batch.operations,
                command_buffer: batch.command.as_raw(),
            })
    }

    pub fn submitted_batch(&self) -> Option<SubmittedBatch> {
        self.submissions.last_batch
    }

    pub(super) fn recording_command(&mut self) -> Result<vk::CommandBuffer, Error> {
        self.end_rendering_scope();
        self.draw_recording_command()
    }

    /// Draws may continue a compatible rendering instance; other commands end it.
    pub(super) fn draw_recording_command(&mut self) -> Result<vk::CommandBuffer, Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if let Some(batch) = &self.submissions.recording {
            return Ok(batch.command);
        }
        self.poll_completed()?;
        let command = self.acquire_command_buffer()?;
        self.submissions.generation = self
            .submissions
            .generation
            .checked_add(1)
            .ok_or(Error::Phase)?;
        self.submissions.recording = Some(RecordingBatch {
            command,
            generation: self.submissions.generation,
            operations: 0,
            queries: Vec::new(),
            releases: Vec::new(),
            buffers: HashSet::new(),
            publications: HashMap::new(),
            upload_pages: Vec::new(),
            rendering: None,
            readbacks: Default::default(),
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
        self.lifetime.check_device_faults()?;
        if self.counters_pending() {
            return Err(Error::Phase);
        }
        self.flush_deferred_readbacks()?;
        let Some(recorded) = self.recorded() else {
            if self.submissions.recording.is_some() {
                return Err(Error::Phase);
            }
            return Ok(None);
        };
        self.end_rendering_scope();
        self.seal_upload_pages();
        // The body belongs to this recording, never to a mutable renderer-wide
        // "last command" slot that a publication helper could replace.
        let body = self
            .submissions
            .recording
            .as_ref()
            .ok_or(Error::Phase)?
            .command;
        let prologue = match self.prepare_buffer_publications(recorded) {
            Ok(prologue) => prologue,
            Err(error) => {
                self.lifetime.faulted.store(true, Ordering::Release);
                return Err(error);
            }
        };
        if self.recorded() != Some(recorded) || prologue == Some(body) {
            eprintln!(
                "vk: recording changed during publication preparation: expected={recorded:?} actual={:?} body={body:?} prologue={prologue:?}",
                self.recorded()
            );
            self.lifetime.faulted.store(true, Ordering::Release);
            return Err(Error::Phase);
        }
        if unsafe { self.logical.device.end_command_buffer(body) }.is_err() {
            self.lifetime.faulted.store(true, Ordering::Release);
            return Err(Error::Submit);
        }
        let value = self.timeline.value(0);
        let commands: Vec<_> = prologue.into_iter().chain(std::iter::once(body)).collect();
        if let Err(error) = self.timeline.enqueue(
            &self.logical.device,
            self.logical.queue,
            &commands,
            value,
            acquire,
            ready,
            self.lifetime.sparse_wait()?,
        ) {
            let (accepted, completed) = self.submissions.progress_values();
            eprintln!(
                "vk submission ownership at failure: accepted={} completed={} recorded={recorded:?} current_releases={} submitted_releases={} command_slots={}",
                accepted,
                completed,
                self.submissions
                    .recording
                    .as_ref()
                    .map_or(0, |batch| batch.releases.len()),
                self.submissions.releases.len(),
                self.submissions.slots.len()
            );
            self.lifetime.faulted.store(true, Ordering::Release);
            return Err(error);
        }
        let batch = self.submissions.recording.take().ok_or(Error::Phase)?;
        let submitted = self.accept_submission(value);
        super::super::buffer::address_ledger::submitted(
            self.lifetime.owner,
            batch.generation,
            value,
        );
        let result = SubmittedBatch {
            submitted,
            last: recorded,
            prologue: prologue.map(|command| command.as_raw()),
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
            command: body,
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
