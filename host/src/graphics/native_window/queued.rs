//! Retain one accepted present intent before the original queue reaches it.
use super::*;
use crate::graphics::{
    Progress, guest_commands::QueueIssue, guest_memory::Resources, native_scene,
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

pub(super) struct Credit {
    pending: Arc<AtomicUsize>,
    wake: Arc<crate::native_threads::Wake>,
}

impl Credit {
    fn claim(pending: &Arc<AtomicUsize>, wake: &Arc<crate::native_threads::Wake>) -> Option<Self> {
        pending
            .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < vk::MAX_PRESENTS_IN_FLIGHT).then(|| count + 1)
            })
            .ok()?;
        Some(Self {
            pending: pending.clone(),
            wake: wake.clone(),
        })
    }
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
    storage: nvn::ImageStorage,
    window: u64,
    crop: Option<[u32; 4]>,
    interval: u32,
    credit: Option<Credit>,
}

impl PresentJob {
    pub(super) fn new(window: u64, owner: &Window, slot: &TextureSlot) -> Result<Self, BootFault> {
        Ok(Self {
            binding: slot.binding.clone(),
            storage: slot.binding.present_storage()?,
            window,
            crop: owner.crop,
            interval: owner.interval,
            credit: None,
        })
    }

    pub(in crate::graphics) fn refers_to(&self, pool: &impl nvn::ResourceQuery) -> bool {
        pool.storage(self.storage)
    }

    pub(in crate::graphics) fn issue(
        mut self,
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
            self.interval,
            self.credit.take(),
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

/// Lock-free `nvnQueuePresentTexture` admission off `owners.gpu` when storage
/// is fixed and no memory pool is closing. Caller holds a `metadata` read lease.
/// Returns `Ok(true)` if admitted or deferred for credit, `Ok(false)` to fall
/// back to `owners.gpu`.
pub(in crate::graphics) fn try_enqueue_shared(
    windows: &SharedWindows,
    present_pending: &Arc<AtomicUsize>,
    present_inbox: &crate::graphics::guest_commands::PresentInbox,
    wake: &Arc<crate::native_threads::Wake>,
    has_closing_pools: bool,
    call: &mut Call<'_>,
    progress: &Progress,
) -> Result<bool, BootFault> {
    if GameWindow::attached().close_requested() {
        return Err(window_closed(call.cpu.pc));
    }
    if has_closing_pools {
        return Ok(false);
    }
    let [queue, window, index] = call.cpu.x[..3].try_into().unwrap();
    let pending = present_pending.clone();
    let Some(credit) = Credit::claim(&pending, &progress.guest) else {
        call.defer_present_credit(move || {
            Ok((pending.load(Ordering::Acquire) < vk::MAX_PRESENTS_IN_FLIGHT).then_some(None))
        })?;
        return Ok(true);
    };
    let mut map = windows.lock()?;
    let (owner, slot) = present_slot_in(&map, window, index)?;
    let mut job = PresentJob::new(window, owner, slot)?;
    if !slot.binding.present_storage_is_fixed() {
        // Virtual storage falls back to inline presentation under owners.gpu.
        return Ok(false);
    }
    if !present_inbox.has_queue(queue) {
        return Err(fault(("invalid NVN present queue", queue)));
    }
    job.credit = Some(credit);
    platform::frame_trace::event(
        "nvn_queued_present",
        format_args!(
            "edge=admitted pending={} capacity={}",
            pending.load(Ordering::Acquire),
            vk::MAX_PRESENTS_IN_FLIGHT,
        ),
    );
    let end = QueueIssue::pending();
    present_inbox.push(queue, job, end.clone())?;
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
    let pending = guest.window.present_pending.clone();
    let Some(credit) = Credit::claim(&pending, &progress.guest) else {
        return call.defer_present_credit(move || {
            Ok((pending.load(Ordering::Acquire) < vk::MAX_PRESENTS_IN_FLIGHT).then_some(None))
        });
    };
    let (mut job, fixed) = {
        let windows = guest.window.windows.lock()?;
        let (owner, slot) = present_slot_in(&windows, window, index)?;
        let job = PresentJob::new(window, owner, slot)?;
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
    guest.resources.for_closing(|pool| {
        if job.refers_to(pool) {
            return Err(fault((
                "NVN present uses pool already closing",
                pool.serial(),
            )));
        }
        Ok(())
    })?;
    // Each accepted intent owns one bounded transport slot until its actual
    // display callback or failure. A prior display attempt does not prevent
    // the next independently acquired texture from entering its own queue.
    job.credit = Some(credit);
    platform::frame_trace::event(
        "nvn_queued_present",
        format_args!(
            "edge=admitted pending={} capacity={}",
            pending.load(Ordering::Acquire),
            vk::MAX_PRESENTS_IN_FLIGHT,
        ),
    );
    if !fixed {
        return job.issue_inline(guest, queue, index, call.cpu.pc);
    }
    let end = QueueIssue::pending();
    guest.commands.drain_present_inbox()?;
    guest.commands.enqueue_present(queue, job, end.clone())?;
    guest.window.accept_present(window, index, end)?;
    Ok(())
}
