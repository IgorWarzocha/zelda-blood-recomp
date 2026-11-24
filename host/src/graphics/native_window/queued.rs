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
        let pixels = if let Some(scene) = scene.as_mut() {
            scene.before_present()?;
            scene.take_pixels().map(|(join, mut samples)| {
                device.finish_scene_window_trace(&source, &mut samples);
                (join, samples)
            })
        } else {
            None
        };
        let copy = state.display.present(
            device,
            renderer,
            &source,
            self.window,
            self.crop,
            self.interval,
            pixels,
            self.credit.take(),
        )?;
        if device.postprocess_lineage().is_some() {
            device.finish_postprocess_lineage(&source, copy.value());
            resources.set_postprocess_lineage(None);
        }
        if let Some(scene) = scene {
            scene.after_present(device);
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
            .accept_present(window, index, QueueIssue::issued(Some(copy)));
        Ok(())
    }
}

pub(super) fn window_closed(pc: u64) -> BootFault {
    BootFault::Stopped {
        pc,
        stop: kernel::Stop::Process(0),
    }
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
    let (owner, slot) = guest.window.present_slot(window, index)?;
    let mut job = PresentJob::new(window, owner, slot)?;
    let fixed = slot.binding.present_storage_is_fixed();
    if !fixed {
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
    guest.commands.enqueue_present(queue, job, end.clone())?;
    guest.window.accept_present(window, index, end);
    Ok(())
}
