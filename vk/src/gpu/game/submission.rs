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
    pub images: HashSet<vk::Image>,
}
#[derive(Default)]
pub(super) struct Submissions {
    accepted: u64,
    completed: u64,
    pub recording: Option<super::recording::RecordingBatch>,
    pub sealed: VecDeque<Sealed>,
    pub generation: u64,
    pub last_batch: Option<super::SubmittedBatch>,
    pub slots: VecDeque<Slot>,
    pub releases: VecDeque<(u64, Release)>,
    pub image_uses: HashMap<vk::Image, Submitted>,
    pub free_commands: Vec<vk::CommandBuffer>,
    pub trace_queries: Option<super::causal_trace::Queries>,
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

    pub(super) fn defer_release(&mut self, release: impl FnOnce(&ash::Device) + Send + 'static) {
        if let Some(batch) = self.submissions.recording.as_mut() {
            batch.releases.push(Box::new(release));
        } else if let Some(sealed) = self.submissions.sealed.back_mut() {
            sealed.batch.releases.push(Box::new(release));
        } else if self.submissions.accepted > self.submissions.completed {
            self.submissions
                .releases
                .push_back((self.submissions.accepted, Box::new(release)));
        } else {
            release(&self.logical.device);
        }
    }

    pub(super) fn accept_submission(&mut self, value: u64) -> Submitted {
        self.submissions.accepted = value;
        self.lifetime.accepted.store(value, Ordering::Release);
        Submitted {
            owner: self.lifetime.owner,
            value,
        }
    }

    pub fn submitted(&self) -> Option<Submitted> {
        (self.submissions.accepted != 0).then_some(Submitted {
            owner: self.lifetime.owner,
            value: self.submissions.accepted,
        })
    }

    pub fn poll_completed(&mut self) -> Result<Completed, Error> {
        self.lifetime.check_device_faults()?;
        let done = self.timeline.completed(&self.logical.device)?;
        self.lifetime.observed.fetch_max(done, Ordering::AcqRel);
        self.retire_submissions(done)?;
        Ok(Completed {
            owner: self.lifetime.owner,
            value: self.submissions.completed,
        })
    }

    pub fn wait_submitted(&mut self, ticket: Submitted) -> Result<Completed, Error> {
        self.lifetime.check_device_faults()?;
        if ticket.owner != self.lifetime.owner || ticket.value > self.submissions.accepted {
            return Err(Error::Phase);
        }
        if self.submissions.completed >= ticket.value {
            return Ok(Completed {
                owner: self.lifetime.owner,
                value: self.submissions.completed,
            });
        }
        self.timeline.wait_value(&self.logical.device, ticket.value)?;
        self.poll_completed()
    }
}
