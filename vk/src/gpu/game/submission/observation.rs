//! Share checked physical progress, never queue acceptance or CPU publication.
use super::*;
use crate::gpu::fence::Timeline;

/// Hardware observation requires no renderer/replay/frontend mutex.
#[derive(Clone)]
pub struct CompletionWaiter {
    pub(super) lifetime: Arc<DeviceLifetime>,
}

impl CompletionWaiter {
    pub(in crate::gpu::game) fn ready_within(
        &self,
        submitted: Submitted,
        timeout: std::time::Duration,
    ) -> Result<bool, Error> {
        let (timeline, value) = self.queue_dependency(submitted)?;
        let owner = &self.lifetime;
        owner.check_device_faults()?;
        if owner.observed.load(Ordering::Acquire) < value {
            let ns = timeout.as_nanos().try_into().unwrap_or(u64::MAX);
            if !timeline
                .wait_value_for(&owner.logical.device, value, ns)
                .map_err(|error| {
                    let error = owner.check_device_faults().err().unwrap_or(error);
                    owner.faulted.store(true, Ordering::Release);
                    error
                })?
            {
                return Ok(false);
            }
            owner.observed.fetch_max(value, Ordering::AcqRel);
        }
        owner.check_device_faults()?;
        Ok(true)
    }

    pub(in crate::gpu::game) fn queue_dependency(
        &self,
        submitted: Submitted,
    ) -> Result<(Arc<Timeline>, u64), Error> {
        if submitted.owner != self.lifetime.owner
            || submitted.value > self.lifetime.accepted.load(Ordering::Acquire)
        {
            return Err(Error::Phase);
        }
        Ok((self.lifetime.timeline.clone(), submitted.value))
    }

    pub fn poll(&self) -> Result<Option<Completed>, Error> {
        let owner = &self.lifetime;
        if owner.faulted.load(Ordering::Acquire) {
            return owner.check_device_faults().and(Err(Error::Device));
        }
        let accepted = owner.accepted.load(Ordering::Acquire);
        let proven = owner.observed.load(Ordering::Acquire);
        let value = if proven >= accepted {
            proven
        } else {
            owner
                .timeline
                .completed(&owner.logical.device)
                .map_err(|error| {
                    let error = owner.check_device_faults().err().unwrap_or(error);
                    owner.faulted.store(true, Ordering::Release);
                    error
                })?
                .min(accepted)
        };
        // A newer device fault remains fatal even when an older physical
        // prefix was already observed by the other owner.
        owner.check_device_faults()?;
        owner.observed.fetch_max(value, Ordering::AcqRel);
        Ok((value != 0).then_some(Completed {
            owner: owner.owner,
            value,
        }))
    }

    pub fn wait(&self, submitted: Submitted) -> Result<Completed, Error> {
        let owner = &self.lifetime;
        if submitted.owner != owner.owner
            || submitted.value > owner.accepted.load(Ordering::Acquire)
        {
            return Err(Error::Phase);
        }
        let proven = owner.observed.load(Ordering::Acquire);
        if proven >= submitted.value {
            owner.check_device_faults()?;
            return Ok(Completed {
                owner: owner.owner,
                value: proven,
            });
        }
        if owner.faulted.load(Ordering::Acquire) {
            return owner.check_device_faults().and(Err(Error::Device));
        }
        owner
            .timeline
            .wait_value(&owner.logical.device, submitted.value)
            .map_err(|error| {
                let error = owner.check_device_faults().err().unwrap_or(error);
                owner.faulted.store(true, Ordering::Release);
                error
            })?;
        self.poll()?
            .filter(|done| done.covers(submitted))
            .ok_or(Error::Fence)
    }
}

impl GameRenderer {
    /// Scheduling hint only. The completion owner may not have observed an
    /// already-finished submission; no retirement or visibility follows.
    pub fn graphics_has_unobserved_work(&self) -> bool {
        self.lifetime.observed.load(Ordering::Relaxed) < self.submissions.accepted
    }

    /// Reuse progress proved by the independent completion owner. With no new
    /// proof, poll normally so retirement still advances without that worker.
    pub(in crate::gpu::game::submission) fn observe_completed(&self) -> Result<u64, Error> {
        let observed = self.lifetime.observed.load(Ordering::Acquire);
        if observed > self.submissions.completed || observed >= self.submissions.accepted {
            self.lifetime.check_device_faults()?;
            return Ok(observed);
        }
        Ok(self
            .completion_waiter()
            .poll()?
            .map_or(0, |done| done.value))
    }
}
