//! Logical body receipts share one real queue token, never synthetic acceptance.
use super::{Release, Slot};
use crate::Error;
use crate::gpu::game::{GameRenderer, Recorded, SubmittedBatch, recording::RecordingBatch};
use ash::vk::{self, Handle};
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicU64, Ordering},
};

#[derive(Clone, Debug)]
pub struct SealedBatch {
    recorded: Recorded,
    accepted: Arc<OnceLock<SubmittedBatch>>,
}

impl SealedBatch {
    pub(in crate::gpu::game) fn new(recorded: Recorded) -> Self {
        Self {
            recorded,
            accepted: Arc::new(OnceLock::new()),
        }
    }

    pub fn recorded(&self) -> Recorded {
        self.recorded
    }

    /// Available only after actual queue acceptance and publication callbacks.
    pub fn submitted(&self) -> Result<SubmittedBatch, Error> {
        self.accepted.get().copied().ok_or(Error::Phase)
    }
}

pub(in crate::gpu::game) struct Sealed {
    pub batch: RecordingBatch,
    pub prologue: Option<vk::CommandBuffer>,
    pub receipt: SealedBatch,
}

impl GameRenderer {
    pub(in crate::gpu::game) fn submit_sealed(
        &mut self,
        acquire: Option<vk::Semaphore>,
        ready: Option<vk::Semaphore>,
    ) -> Result<Option<SubmittedBatch>, Error> {
        self.lifetime.check_device_faults()?;
        if self.submissions.sealed.is_empty() {
            return Ok(None);
        }
        // Each frozen publication belongs immediately before its own body.
        // Moving all prologues to the front would overwrite earlier job inputs.
        let commands: Vec<_> = self
            .submissions
            .sealed
            .iter()
            .flat_map(|sealed| sealed.prologue.into_iter().chain([sealed.batch.command]))
            .collect();
        let value = self.timeline.value(0);
        let trace = platform::frame_trace::Span::begin(
            "native_enqueue",
            format_args!(
                "owner={} token={value} acquire={acquire:?} ready={ready:?} command_count={}",
                self.lifetime.owner,
                commands.len()
            ),
        );
        let result = self.lifetime.sparse_wait().and_then(|sparse| {
            platform::frame_trace::event(
                "native_dependencies",
                format_args!(
                    "owner={} token={value} sparse={sparse:?} acquire={acquire:?}",
                    self.lifetime.owner
                ),
            );
            self.timeline.enqueue(
                &self.logical.device,
                self.logical.queue,
                &commands,
                value,
                acquire,
                ready,
                sparse,
            )
        });
        drop(trace);
        platform::frame_trace::event(
            "native_enqueue_result",
            format_args!(
                "owner={} token={value} result={result:?}",
                self.lifetime.owner
            ),
        );
        if let Err(error) = result {
            let (accepted, completed) = self.submissions.progress_values();
            eprintln!(
                "vk sealed submit failed: accepted={accepted} completed={completed} retained_bodies={} commands={}",
                self.submissions.sealed.len(),
                commands.len(),
            );
            self.lifetime.faulted.store(true, Ordering::Release);
            return Err(error);
        }
        let submitted = self.accept_submission(value);
        // Do not detach ANY resource owners until every callback succeeds.
        // An error after queue acceptance is sticky and retains the full prefix
        // for command-pool reset and idle teardown, without successful receipts.
        for sealed in &self.submissions.sealed {
            let result = SubmittedBatch {
                submitted,
                last: sealed.receipt.recorded,
                prologue: sealed.prologue.map(|command| command.as_raw()),
            };
            crate::gpu::buffer::address_ledger::submitted(
                self.lifetime.owner,
                sealed.batch.generation,
                value,
            );
            for use_ in sealed.batch.publications.values() {
                if let Err(error) = use_.source.submitted(result) {
                    self.lifetime.faulted.store(true, Ordering::Release);
                    return Err(error);
                }
            }
        }
        let bodies = self.submissions.sealed.len();
        if bodies > 1 {
            static GROUPS: AtomicU64 = AtomicU64::new(0);
            static BODIES: AtomicU64 = AtomicU64::new(0);
            BODIES.fetch_add(bodies as u64, Ordering::Relaxed);
            let groups = GROUPS.fetch_add(1, Ordering::Relaxed) + 1;
            if groups.is_power_of_two() {
                eprintln!(
                    "vk.native_batch groups={groups} bodies={} last_bodies={bodies} last_commands={} physical_token={value}; acceptance only, completion remains fault-checked",
                    BODIES.load(Ordering::Relaxed),
                    commands.len(),
                );
            }
        }
        while let Some(sealed) = self.submissions.sealed.pop_front() {
            let result = SubmittedBatch {
                submitted,
                last: sealed.receipt.recorded,
                prologue: sealed.prologue.map(|command| command.as_raw()),
            };
            let batch = sealed.batch;
            platform::frame_trace::event(
                "native_accept",
                format_args!(
                    "owner={} token={value} generation={} body={} prologue={:?}",
                    self.lifetime.owner,
                    batch.generation,
                    batch.command.as_raw(),
                    sealed.prologue.map(|c| c.as_raw())
                ),
            );
            for &image in &batch.images {
                self.submissions.image_uses.insert(image, submitted);
            }
            for buffer in batch.buffers {
                if self.buffers.contains_key(&buffer) {
                    self.submissions.buffer_uses.insert(buffer, submitted);
                }
            }
            if let Some(command) = sealed.prologue {
                self.submissions.slots.push_back(Slot {
                    value,
                    command,
                    queries: Vec::new(),
                    images: Default::default(),
                });
            }
            self.submissions.slots.push_back(Slot {
                value,
                command: batch.command,
                queries: batch.queries,
                images: batch.images,
            });
            self.submissions
                .releases
                .extend(batch.releases.into_iter().map(|release| (value, release)));
            if sealed.receipt.accepted.set(result).is_err() {
                self.lifetime.faulted.store(true, Ordering::Release);
                return Err(Error::Phase);
            }
            self.submissions.last_batch = Some(result);
        }
        Ok(self.submissions.last_batch)
    }

    /// Attach a destroyed buffer to its last not-yet-accepted body, even if
    /// another job is now recording. Public IDs may disappear before enqueue.
    pub(in crate::gpu::game) fn defer_sealed_buffer_release(
        &mut self,
        id: u64,
        release: Release,
    ) -> Result<(), Release> {
        if let Some(sealed) = self
            .submissions
            .sealed
            .iter_mut()
            .rev()
            .find(|sealed| sealed.batch.buffers.contains(&id))
        {
            sealed.batch.releases.push(release);
            Ok(())
        } else {
            Err(release)
        }
    }
}
