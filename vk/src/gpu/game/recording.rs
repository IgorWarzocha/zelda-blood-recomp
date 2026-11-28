//! Logical recordings for presentation and preparation surfaces.
use super::{GameRenderer, Submitted, submission::Release};
use crate::Error;
use ash::vk::{self, Handle};
use std::collections::HashSet;
use std::sync::atomic::Ordering;

/// Recorded commands are not a hardware submission or completion proof.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Recorded {
    owner: u64,
    generation: u64,
    ordinal: u64,
    command_buffer: u64,
}
impl Recorded {
    pub fn covers(self, recorded: Recorded) -> bool {
        recorded.owner == self.owner
            && (recorded.generation < self.generation
                || (recorded.generation == self.generation
                    && recorded.command_buffer == self.command_buffer
                    && recorded.ordinal <= self.ordinal))
    }
}

/// A successfully accepted hardware prefix covers its recording and all older
/// recordings from the same renderer.
#[derive(Clone, Copy, Debug)]
pub struct SubmittedBatch {
    pub(super) submitted: Submitted,
}
impl SubmittedBatch {
    pub fn submitted(self) -> Submitted {
        self.submitted
    }
}

pub(super) struct RecordingBatch {
    pub command: vk::CommandBuffer,
    pub generation: u64,
    pub operations: u64,
    pub releases: Vec<Release>,
    pub images: HashSet<vk::Image>,
    pub upload_pages: Vec<super::upload_arena::Page>,
    pub trace: Option<super::causal_trace::Mark>,
}

impl RecordingBatch {
    pub(super) fn position(&self, owner: u64) -> Recorded {
        Recorded {
            owner,
            generation: self.generation,
            ordinal: self.operations,
            command_buffer: self.command.as_raw(),
        }
    }
}

impl GameRenderer {
    pub(super) fn acquire_command_buffer(&mut self) -> Result<vk::CommandBuffer, Error> {
        let command = if let Some(command) = self.submissions.free_commands.pop() {
            command
        } else {
            unsafe {
                self.logical.device.allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(self.command_pool)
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
            || self
                .submissions
                .sealed
                .iter()
                .any(|sealed| sealed.batch.command == command)
        {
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
            .map(|batch| batch.position(self.lifetime.owner))
    }

    pub(super) fn recording_command(&mut self) -> Result<vk::CommandBuffer, Error> {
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
            releases: Vec::new(),
            images: HashSet::new(),
            upload_pages: Vec::new(),
            trace: None,
        });
        let result = unsafe {
            self.logical.device.begin_command_buffer(
                command,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )
        };
        if result.is_err() {
            self.lifetime.faulted.store(true, Ordering::Release);
            return Err(Error::Submit);
        }
        let trace = self.trace_gpu_begin(command, "body", self.submissions.generation);
        self.submissions.recording.as_mut().unwrap().trace = trace;
        Ok(command)
    }

    pub(super) fn transfer_recording_command(&mut self) -> Result<vk::CommandBuffer, Error> {
        self.recording_command()
    }

    pub(super) fn record_operation(&mut self) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let batch = self.submissions.recording.as_mut().ok_or(Error::Phase)?;
        batch.operations = batch.operations.checked_add(1).ok_or(Error::Phase)?;
        Ok(())
    }

    #[track_caller]
    pub(super) fn flush_recorded(
        &mut self,
        reason: &'static str,
    ) -> Result<Option<SubmittedBatch>, Error> {
        self.flush_recorded_sync(None, None, "inline", reason)
    }

    #[track_caller]
    pub(super) fn flush_recorded_sync(
        &mut self,
        acquire: Option<vk::Semaphore>,
        ready: Option<vk::Semaphore>,
        route: &'static str,
        reason: &'static str,
    ) -> Result<Option<SubmittedBatch>, Error> {
        self.seal_recorded()?;
        self.submit_sealed(acquire, ready, route, reason)
    }

    pub fn seal_recorded(&mut self) -> Result<Option<super::SealedBatch>, Error> {
        self.lifetime.check_device_faults()?;
        let Some(recorded) = self.recorded() else {
            if self.submissions.recording.is_some() {
                return Err(Error::Phase);
            }
            return Ok(None);
        };
        self.seal_upload_pages();
        let body = self
            .submissions
            .recording
            .as_ref()
            .ok_or(Error::Phase)?
            .command;
        let trace = self
            .submissions
            .recording
            .as_mut()
            .and_then(|batch| batch.trace.take());
        self.trace_gpu_end(body, trace);
        if unsafe { self.logical.device.end_command_buffer(body) }.is_err() {
            self.lifetime.faulted.store(true, Ordering::Release);
            return Err(Error::Submit);
        }
        let batch = self.submissions.recording.take().ok_or(Error::Phase)?;
        let receipt = super::SealedBatch::new(recorded);
        self.submissions
            .sealed
            .push_back(super::submission::Sealed {
                batch,
                receipt: receipt.clone(),
            });
        Ok(Some(receipt))
    }
}
