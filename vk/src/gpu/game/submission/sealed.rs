//! Logical bodies keep their own physical signals within one queue submission.
use super::{Release, Slot, Submitted};
use crate::Error;
use crate::gpu::game::{GameRenderer, Recorded, SubmittedBatch, recording::RecordingBatch};
use ash::vk;
use std::sync::{Arc, OnceLock, atomic::Ordering};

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

    pub fn submitted(&self) -> Result<SubmittedBatch, Error> {
        self.accepted.get().copied().ok_or(Error::Phase)
    }
}

pub(in crate::gpu::game) struct Sealed {
    pub batch: RecordingBatch,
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
        let batches: Vec<_> = self
            .submissions
            .sealed
            .iter()
            .map(|sealed| crate::gpu::fence::Batch {
                commands: vec![sealed.batch.command],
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
        let result = {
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
                None,
                self.external_dependency
                    .as_ref()
                    .map(|(timeline, value)| (timeline.semaphore, *value)),
            )
        };
        drop(trace);
        if let Err(error) = result {
            self.lifetime.faulted.store(true, Ordering::Release);
            return Err(error);
        }
        let accepted = self.accept_submission(value);
        if let Some((timeline, _)) = self.external_dependency.take() {
            self.retain_until_complete(timeline);
        }
        let mut last = None;
        for (sealed, batch) in self.submissions.sealed.drain(..).zip(batches) {
            let submitted = Submitted {
                value: batch.value,
                ..accepted
            };
            let result = SubmittedBatch { submitted };
            let _ = sealed.receipt.accepted.set(result);
            last = Some(result);
            let mut batch_releases = sealed.batch.releases;
            for page in sealed.batch.upload_pages {
                let lifetime = self.lifetime.clone();
                batch_releases.push(Box::new(move |_: &ash::Device| {
                    lifetime.recycle_buffer(super::super::buffer_pool::Kind::Upload, page.buffer);
                }) as Release);
            }
            for image in &sealed.batch.images {
                self.submissions.image_uses.insert(*image, submitted);
            }
            for release in batch_releases {
                self.submissions.releases.push_back((batch.value, release));
            }
            self.submissions.slots.push_back(Slot {
                value: batch.value,
                command: sealed.batch.command,
                images: sealed.batch.images,
            });
        }
        self.submissions.last_batch = last;
        Ok(last)
    }
}
