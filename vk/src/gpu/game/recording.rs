//! Logical recordings retain distinct bodies and publication prologues.
use super::{GameRenderer, Submitted, counter::query::Query, submission::Release};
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

    pub fn same_body(self, other: Recorded) -> bool {
        self.owner == other.owner
            && self.generation == other.generation
            && self.command_buffer == other.command_buffer
    }

    /// Recording order only, not queue acceptance or physical completion.
    pub fn covers(self, recorded: Recorded) -> bool {
        recorded.owner == self.owner
            && (recorded.generation < self.generation
                || (recorded.generation == self.generation
                    && recorded.command_buffer == self.command_buffer
                    && recorded.ordinal <= self.ordinal))
    }
}

/// A successfully accepted hardware prefix covers its recording and all older
/// recordings from the same renderer. Failed recordings cannot be skipped.
#[derive(Clone, Copy, Debug)]
pub struct SubmittedBatch {
    pub(super) submitted: Submitted,
    pub(super) last: Recorded,
    pub(super) prologue: Option<u64>,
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
        self.last.covers(recorded)
    }
}

pub(super) struct RecordingBatch {
    pub command: vk::CommandBuffer,
    pub generation: u64,
    pub operations: u64,
    pub queries: Vec<Arc<Query>>,
    pub releases: Vec<Release>,
    pub buffers: HashSet<u64>,
    pub images: HashSet<vk::Image>,
    pub publications: HashMap<u64, super::buffer_publication::PublicationUse>,
    pub upload_pages: Vec<super::upload_arena::Page>,
    pub descriptor_pages: HashMap<vk::DescriptorSetLayout, super::descriptor_arena::Page>,
    pub rendering: Option<super::rendering_scope::Scope>,
    // A real graphics counter observation nominates the next draw for an
    // in-scope query. A later rendering exit invalidates this continuation.
    pub counter_corridor: bool,
    pub draw_state: super::graphics::DrawState,
    pub readbacks: super::buffer_readback::RecordingReadbacks,
    pub trace: Option<super::causal_trace::Mark>,
    /// Decoded ASTC texels already recorded into this submission.
    pub astc_texels: u64,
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
    /// Cached diagnostic value only: not a Completed proof or a fresh poll.
    pub fn observed_completion_value(&self) -> u64 {
        self.submissions.progress_values().1
    }

    /// Fresh or physically retired-and-reset; never reset an acquired live body.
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
                .any(|sealed| sealed.batch.command == command || sealed.prologue == Some(command))
        {
            eprintln!(
                "vk: command buffer ownership collision before recording: command={command:?} recording={:?} submitted_slots={} free_slots={}",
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
            .map(|batch| batch.position(self.lifetime.owner))
    }

    pub fn submitted_batch(&self) -> Option<SubmittedBatch> {
        self.submissions.last_batch
    }

    /// Capture the latest frozen predecessor before later jobs are recorded.
    /// Its receipt remains pending until the actual queue submission succeeds.
    pub fn sealed_batch(&self) -> Option<super::SealedBatch> {
        self.submissions
            .sealed
            .back()
            .map(|sealed| sealed.receipt.clone())
    }

    pub(super) fn recording_command(&mut self) -> Result<vk::CommandBuffer, Error> {
        self.end_rendering_scope();
        if let Some(batch) = self.submissions.recording.as_mut() {
            batch.draw_state = Default::default();
        }
        self.draw_recording_command()
    }

    /// Copies, fills and barriers end rendering but do not change Vulkan's
    /// graphics bindings, push data or dynamic state. Shader/binding commands
    /// still use recording_command so their state changes invalidate the cache.
    pub(super) fn transfer_recording_command(&mut self) -> Result<vk::CommandBuffer, Error> {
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
            images: HashSet::new(),
            publications: HashMap::new(),
            upload_pages: Vec::new(),
            descriptor_pages: HashMap::new(),
            rendering: None,
            counter_corridor: false,
            draw_state: Default::default(),
            readbacks: Default::default(),
            trace: None,
            astc_texels: 0,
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
    #[track_caller]
    pub(super) fn flush_recorded(
        &mut self,
        reason: &'static str,
    ) -> Result<Option<SubmittedBatch>, Error> {
        self.flush_recorded_sync(None, None, "inline", reason)
    }

    #[track_caller]
    pub fn flush_staged(&mut self, reason: &'static str) -> Result<Option<SubmittedBatch>, Error> {
        self.flush_recorded_sync(None, None, "staged", reason)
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

    /// Freeze this body's CPU publication before adopting another logical job.
    /// Sealing is not queue acceptance; the renderer retains all native owners.
    pub fn seal_recorded(&mut self) -> Result<Option<super::SealedBatch>, Error> {
        let _trace = platform::frame_trace::Span::begin(
            "seal",
            format_args!("generation={}", self.submissions.generation),
        );
        self.lifetime.check_device_faults()?;
        self.finish_counter_segment("submission")?;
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
        platform::frame_trace::event(
            "sealed",
            format_args!("recorded={recorded:?} prologue={prologue:?}"),
        );
        self.submissions
            .sealed
            .push_back(super::submission::Sealed {
                batch,
                prologue,
                receipt: receipt.clone(),
            });
        // Retain the sealed body/prologue even if a source rejects the phase
        // transition. A partial callback cannot make the prefix submit-safe.
        let sealed = self.submissions.sealed.back().ok_or(Error::Phase)?;
        for use_ in sealed.batch.publications.values() {
            if let Err(error) = use_.source.sealed(recorded) {
                self.lifetime.faulted.store(true, Ordering::Release);
                return Err(error);
            }
        }
        Ok(Some(receipt))
    }
}
