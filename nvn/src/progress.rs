//! Wait for an issued queue prefix or a host-side scheduling change. The
//! interrupt semaphore is never submitted and cannot advance a guest receipt.
use crate::{Device, Error, Submission, timeline::Timeline};
use ash::vk;
use std::sync::{Arc, Mutex};

pub struct ProgressWait {
    interrupt: Arc<Timeline>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    value: u64,
    armed: bool,
    failed: Option<vk::Result>,
}

impl Device {
    pub fn progress_wait(&self) -> Result<ProgressWait, Error> {
        Ok(ProgressWait {
            interrupt: Timeline::new(self.context())?,
            state: Mutex::default(),
        })
    }
}

impl ProgressWait {
    /// Events have no Vulkan host wait operation. Recheck the actual device
    /// event at the existing bounded wait, while preserving host interruption.
    pub fn wait_observation(
        &self,
        receipt: &crate::HostObservation,
        changed: impl FnOnce() -> bool,
        ns: u64,
    ) -> Result<(), Error> {
        self.wait(&receipt.wait_target()?, changed, receipt.recheck_ns(ns))?;
        if receipt.producer_position().is_some() {
            // Remember a real tail completion without consuming its possibly
            // later shader verdict. An unset event after that tail is an error,
            // never a substitute completion or an indefinitely ready semaphore.
            receipt.physical().wait_physical(0)?;
        }
        Ok(())
    }

    pub fn interrupt(&self) {
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if !std::mem::take(&mut s.armed) {
            return;
        }
        let info = vk::SemaphoreSignalInfo::default()
            .semaphore(self.interrupt.semaphore)
            .value(s.value);
        if let Err(err) = unsafe { self.interrupt.ctx.vk.signal_semaphore(&info) } {
            s.failed = Some(err);
        }
    }

    /// Sole worker. Snapshot was taken before inspecting the queue. Recheck
    /// it under the interrupt lock to cover notification before/during arming.
    /// Always re-evaluate the queue: an interrupt is not a GPU verdict.
    pub fn wait(
        &self,
        receipt: &Submission,
        changed: impl FnOnce() -> bool,
        ns: u64,
    ) -> Result<(), Error> {
        if !Arc::ptr_eq(&receipt.timeline.ctx, &self.interrupt.ctx) {
            return Err(Error::WrongDevice);
        }
        let value = {
            let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(err) = s.failed {
                return Err(err.into());
            }
            if changed() {
                return Ok(());
            }
            if s.armed {
                return Err(Error::Invalid("concurrent NVN progress wait"));
            }
            s.value = s
                .value
                .checked_add(1)
                .ok_or(Error::Invalid("interrupt timeline exhausted"))?;
            s.armed = true;
            s.value
        };
        let semaphores = [receipt.timeline.semaphore, self.interrupt.semaphore];
        let values = [receipt.value, value];
        let info = vk::SemaphoreWaitInfo::default()
            .flags(vk::SemaphoreWaitFlags::ANY)
            .semaphores(&semaphores)
            .values(&values);
        // A failed host signal must not strand shutdown. This watchdog is
        // independent of ordinary GPU completion and logical queue notifications.
        let result = unsafe {
            self.interrupt
                .ctx
                .vk
                .wait_semaphores(&info, ns.min(5_000_000_000))
        };
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        s.armed = false;
        if let Some(err) = s.failed {
            return Err(err.into());
        }
        match result {
            Ok(()) | Err(vk::Result::TIMEOUT) => Ok(()),
            Err(e) => receipt.timeline.track(Err(e.into())),
        }
    }
}
