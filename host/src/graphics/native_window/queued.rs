//! Retain one accepted present intent before the original queue reaches it.
use super::*;
use crate::graphics::{
    Progress, guest_commands::QueueIssue, guest_memory::Resources, native_scene,
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

pub(super) struct Credit {
    pending: Arc<AtomicUsize>,
    wake: Arc<crate::native_threads::Wake>,
}

impl Drop for Credit {
    fn drop(&mut self) {
        let previous = self.pending.fetch_sub(1, Ordering::AcqRel);
        debug_assert!(previous != 0);
        self.wake.notify();
    }
}

pub(in crate::graphics) struct PresentJob {
    binding: TextureBinding,
    window: u64,
    crop: Option<[u32; 4]>,
    interval: u32,
    credit: Credit,
}

impl PresentJob {
    fn paced(interval: u32) -> bool {
        // MAILBOX does not enforce the guest's one-refresh interval.
        interval > 1 || (interval == 1 && !*UNCAPPED)
    }

    fn capacity(interval: u32) -> usize {
        // The guest can prepare its next image while this one waits for
        // display. Filling every physical WSI slot here adds input latency.
        if Self::paced(interval) {
            1
        } else {
            vk::MAX_PRESENTS_IN_FLIGHT
        }
    }

    fn admit(
        window: u64,
        owner: &Window,
        slot: &TextureSlot,
        pending: &Arc<AtomicUsize>,
        call: &mut Call<'_>,
        progress: &Progress,
    ) -> Result<Option<Self>, BootFault> {
        let limit = Self::capacity(owner.interval);
        if pending
            .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < limit).then(|| count + 1)
            })
            .is_err()
        {
            let pending = pending.clone();
            call.defer_present_credit(move || {
                Ok((pending.load(Ordering::Acquire) < limit).then_some(None))
            })?;
            return Ok(None);
        }
        let credit = Credit {
            pending: pending.clone(),
            wake: progress.guest.clone(),
        };
        slot.binding.present_storage()?;
        Ok(Some(Self {
            binding: slot.binding.clone(),
            window,
            crop: owner.crop,
            interval: owner.interval,
            credit,
        }))
    }

    fn trace_admission(&self, call: &Call<'_>) {
        platform::frame_trace::event(
            "nvn_queued_present",
            format_args!(
                "edge=admitted pending={} capacity={} interval={} lr={:#x}",
                self.credit.pending.load(Ordering::Acquire),
                Self::capacity(self.interval),
                self.interval,
                call.cpu.x[30],
            ),
        );
    }

    pub(in crate::graphics) fn issue(
        self,
        device: &mut nvn::Device,
        renderer: &mut vk::GameRenderer,
        scene: &mut Option<native_scene::State>,
        resources: &mut Resources,
        state: &mut State,
    ) -> Result<Option<nvn::Submission>, BootFault> {
        // SDL close is a process-stop request, not a device failure. It may
        // arrive while the admission is still queued. Once issue starts, keep
        // the normal copy, WSI disposition and error path to retirement.
        if GameWindow::attached().close_requested() {
            return Ok(None);
        }
        let source = self.binding.present_source()?;
        if let Some(scene) = scene.as_mut() {
            scene.before_present()?;
        }
        let _ = resources;
        let copy = state.display.present(
            device,
            renderer,
            &source,
            self.window,
            self.crop,
            if Self::paced(self.interval) {
                Duration::from_nanos(u64::from(self.interval) * 1_000_000_000 / 60)
            } else {
                Duration::ZERO
            },
            self.credit,
        )?;
        if let Some(scene) = scene {
            scene.after_present();
        }
        Ok(Some(copy))
    }

    pub(super) fn issue_inline(
        self,
        guest: &mut GuestDevice,
        queue: u64,
        index: u64,
        pc: u64,
    ) -> Result<(), BootFault> {
        let window = self.window;
        guest.commands.queue_tail(queue)?;
        let Some(copy) = self.issue(
            &mut guest.device,
            &mut guest.renderer,
            &mut guest.scene,
            &mut guest.resources,
            &mut guest.window,
        )?
        else {
            return Err(window_closed(pc));
        };
        guest.commands.record_present_copy(queue, copy.clone())?;
        guest
            .window
            .accept_present(window, index, QueueIssue::issued(Some(copy)))?;
        Ok(())
    }
}

pub(super) fn window_closed(pc: u64) -> BootFault {
    BootFault::Stopped {
        pc,
        stop: kernel::Stop::Process(0),
    }
}

/// Admit `nvnQueuePresentTexture` without `owners.gpu` when storage
/// is fixed and no memory pool is closing. Caller holds a `metadata` read lease.
/// Returns `Ok(true)` if admitted or deferred for credit, `Ok(false)` to fall
/// back to `owners.gpu`.
pub(in crate::graphics) fn try_enqueue_shared(
    windows: &SharedWindows,
    present_pending: &Arc<AtomicUsize>,
    present_inbox: &crate::graphics::guest_commands::PresentInbox,
    wake: &Arc<crate::native_threads::Wake>,
    call: &mut Call<'_>,
    progress: &Progress,
) -> Result<bool, BootFault> {
    if GameWindow::attached().close_requested() {
        return Err(window_closed(call.cpu.pc));
    }
    let [queue, window, index] = call.cpu.x[..3].try_into().unwrap();
    let mut map = windows.lock()?;
    let (owner, slot) = present_slot_in(&map, window, index)?;
    if !slot.binding.present_storage_is_fixed() {
        // Inline issue owns admission for virtual storage.
        return Ok(false);
    }
    let Some(job) = PresentJob::admit(window, owner, slot, present_pending, call, progress)? else {
        return Ok(true);
    };
    if !present_inbox.has_queue(queue) {
        return Err(fault(("invalid NVN present queue", queue)));
    }
    job.trace_admission(call);
    let end = QueueIssue::pending();
    present_inbox.push(queue, job, end.clone());
    accept_present_in(&mut map, window, index, end);
    drop(map);
    wake.notify();
    Ok(true)
}

pub(super) fn enqueue(
    guest: &mut GuestDevice,
    call: &mut Call<'_>,
    progress: &Progress,
) -> Result<(), BootFault> {
    if GameWindow::attached().close_requested() {
        return Err(window_closed(call.cpu.pc));
    }
    let [queue, window, index] = call.cpu.x[..3].try_into().unwrap();
    let (job, fixed) = {
        let windows = guest.window.windows.lock()?;
        let (owner, slot) = present_slot_in(&windows, window, index)?;
        let Some(job) = PresentJob::admit(
            window,
            owner,
            slot,
            &guest.window.present_pending,
            call,
            progress,
        )?
        else {
            return Ok(());
        };
        let fixed = slot.binding.present_storage_is_fixed();
        (job, fixed)
    };
    if !fixed {
        guest.commands.drain_present_inbox()?;
        if guest.commands.defer_queue_issue(call, queue)? {
            return Ok(());
        }
        platform::frame_trace::event(
            "nvn_queued_present",
            format_args!("edge=fallback reason=virtual-storage"),
        );
    }
    job.trace_admission(call);
    if !fixed {
        return job.issue_inline(guest, queue, index, call.cpu.pc);
    }
    let end = QueueIssue::pending();
    guest.commands.drain_present_inbox()?;
    guest.commands.enqueue_present(queue, job, end.clone())?;
    guest.window.accept_present(window, index, end)?;
    Ok(())
}
