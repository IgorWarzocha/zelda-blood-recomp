//! Logical bodies keep their own physical signals within one queue submission.
use super::{Release, Slot, Submitted};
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
    #[track_caller]
    pub(in crate::gpu::game) fn submit_sealed(
        &mut self,
        acquire: Option<vk::Semaphore>,
        ready: Option<vk::Semaphore>,
        route: &'static str,
        reason: &'static str,
    ) -> Result<Option<SubmittedBatch>, Error> {
        self.lifetime.check_device_faults()?;
        if self.submissions.sealed.is_empty() {
            return Ok(None);
        }
        // Each frozen publication belongs immediately before its own body.
        // Moving all prologues to the front would overwrite earlier job inputs.
        let batches: Vec<_> = self
            .submissions
            .sealed
            .iter()
            .map(|sealed| crate::gpu::fence::Batch {
                commands: sealed
                    .prologue
                    .into_iter()
                    .chain([sealed.batch.command])
                    .collect(),
                value: self.timeline.value(0),
            })
            .collect();
        let first_value = batches.first().ok_or(Error::Phase)?.value;
        let value = batches.last().ok_or(Error::Phase)?.value;
        let command_count: usize = batches.iter().map(|batch| batch.commands.len()).sum();
        let trace = platform::frame_trace::Span::begin(
            "native_enqueue",
            format_args!(
                "owner={} token={value} first_token={first_value} acquire={acquire:?} ready={ready:?} command_count={command_count} route={route} reason={reason} caller={}",
                self.lifetime.owner,
                std::panic::Location::caller(),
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
            let _queue_access = self
                .logical
                .queue_access
                .lock()
                .map_err(|_| Error::Device)?;
            self.timeline.enqueue(
                &self.logical.device,
                self.queue,
                &batches,
                acquire,
                ready,
                sparse,
                self.external_dependency
                    .as_ref()
                    .map(|(timeline, value)| (timeline.semaphore, *value)),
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
                command_count,
            );
            self.lifetime.faulted.store(true, Ordering::Release);
            return Err(error);
        }
        let accepted = self.accept_submission(value);
        if let Some((timeline, _)) = self.external_dependency.take() {
            self.retain_until_complete(timeline);
        }
        // Do not detach ANY resource owners until every callback succeeds.
        // An error after queue acceptance is sticky and retains the full prefix
        // for command-pool reset and idle teardown, without successful receipts.
        for (sealed, batch) in self.submissions.sealed.iter().zip(&batches) {
            let submitted = Submitted {
                value: batch.value,
                ..accepted
            };
            let result = SubmittedBatch {
                submitted,
                last: sealed.receipt.recorded,
                prologue: sealed.prologue.map(|command| command.as_raw()),
            };
            crate::gpu::buffer::address_ledger::submitted(
                self.lifetime.owner,
                sealed.batch.generation,
                batch.value,
            );
            for use_ in sealed.batch.publications.values() {
                if let Err(error) = use_.source.submitted(result) {
                    self.lifetime.faulted.store(true, Ordering::Release);
                    return Err(error);
                }
            }
        }
        let bodies = batches.len();
        if bodies > 1 {
            static GROUPS: AtomicU64 = AtomicU64::new(0);
            static BODIES: AtomicU64 = AtomicU64::new(0);
            BODIES.fetch_add(bodies as u64, Ordering::Relaxed);
            let groups = GROUPS.fetch_add(1, Ordering::Relaxed) + 1;
            if groups.is_power_of_two() {
                eprintln!(
                    "vk.native_batch groups={groups} bodies={} last_bodies={bodies} last_commands={command_count} physical_tokens={first_value}..={value}; acceptance only, completion remains fault-checked",
                    BODIES.load(Ordering::Relaxed),
                );
            }
        }
        for native in batches {
            let sealed = self.submissions.sealed.pop_front().ok_or_else(|| {
                self.lifetime.faulted.store(true, Ordering::Release);
                Error::Phase
            })?;
            let value = native.value;
            let submitted = Submitted { value, ..accepted };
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
                if self.buffer_id_live(buffer) {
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
