//! The presentation engine releases a swapchain image through a fence waited
//! on the CPU. A queue wait for that release sits in front of every later
//! submission on the same queue. AMD's Windows driver returns from
//! `vkAcquireNextImageKHR` at once and signals the fence later; a covered
//! window may never signal it.
//!
//! Longshot `7f880b33ffc596bcd8c646a167cf54a8dbab1ee6`.

use super::*;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

/// Long enough for a driver to signal an image it has already released.
/// Later attempts only poll the held image.
const FRESH_WAIT_NS: u64 = 1_000_000;
const GUEST_RETRY_BUDGET: Duration = Duration::from_millis(16);
const GUEST_RETRY_STEP: Duration = Duration::from_millis(1);

pub(super) struct ReadyImage {
    pub index: u32,
    pub suboptimal: bool,
    pub slot: usize,
    pub acquire_ns: u64,
}

pub(super) enum Acquired {
    Ready(ReadyImage),
    Unavailable(PresentUnavailable),
}

#[derive(Debug, Default)]
pub(super) struct GuestAcquireTrace {
    pub(super) probes: u32,
    pub(super) first_unavailable: Option<PresentUnavailable>,
    pub(super) end: AcquireEnd,
    pub(super) elapsed_ns: u64,
}

#[derive(Debug, Default)]
pub(super) enum AcquireEnd {
    #[default]
    NotEntered,
    Ready,
    Unavailable,
    Error,
    Deadline,
    Stopping,
}

impl GuestAcquireTrace {
    fn probe(&mut self, started: Instant, result: &Result<Acquired, Error>) {
        if self.probes == 0
            && let Ok(Acquired::Unavailable(reason)) = result
        {
            self.first_unavailable = Some(*reason);
        }
        self.probes += 1;
        self.finish(
            started,
            match result {
                Ok(Acquired::Ready(_)) => AcquireEnd::Ready,
                Ok(Acquired::Unavailable(_)) => AcquireEnd::Unavailable,
                Err(_) => AcquireEnd::Error,
            },
        );
    }

    fn finish(&mut self, started: Instant, end: AcquireEnd) {
        self.end = end;
        self.elapsed_ns = nanos(started);
    }
}

impl GameRenderer {
    // Acquire/overlay storage is independent of swapchain image ownership.
    fn available_present_slot(&mut self) -> Result<usize, Error> {
        let completed = self.poll_completed()?;
        let present = self.graphics.present.as_mut().ok_or(Error::Surface)?;
        for offset in 0..present.slots.len() {
            let index = (present.next_slot + offset) % present.slots.len();
            let slot = &mut present.slots[index];
            if slot
                .submitted
                .is_none_or(|ticket| completed.is_some_and(|done| done.covers(ticket)))
            {
                slot.submitted = None;
                return Ok(index);
            }
        }
        if present.slots.len() < MAX_PRESENTS_IN_FLIGHT {
            let index = present.slots.len();
            present.slots.push(PresentSlot { submitted: None });
            eprintln!(
                "vk: present ring grew slots={} limit={MAX_PRESENTS_IN_FLIGHT}; physical tickets retained, per-image WSI ready semaphores unchanged",
                present.slots.len()
            );
            return Ok(index);
        }
        // Every slot is busy. Wait for the earliest actual ticket, not the
        // cyclic cursor (reuse can change that order). All tickets belong to
        // this presentation timeline; no unrelated later frontier is needed.
        let (index, ticket) = present
            .slots
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| slot.submitted.map(|ticket| (index, ticket)))
            .min_by_key(|(_, ticket)| ticket.value())
            .ok_or(Error::Phase)?;
        let _wait = platform::frame_trace::Span::begin(
            "present_slot_wait",
            format_args!(
                "slots={} slot={index} ticket={ticket:?}",
                present.slots.len()
            ),
        );
        self.wait_submitted(ticket)?;
        self.graphics.present.as_mut().ok_or(Error::Surface)?.slots[index].submitted = None;
        Ok(index)
    }

    pub(super) fn acquire_swapchain_image(
        &mut self,
        id: u64,
        window_extent: vk::Extent2D,
        source_srgb: bool,
        overlay: bool,
        source: WsiSource<'_>,
    ) -> Result<Acquired, Error> {
        let started = Instant::now();
        let deadline = started + GUEST_RETRY_BUDGET;
        let acquired = self.try_acquire_swapchain_image(
            id,
            window_extent,
            source_srgb,
            overlay,
            matches!(source, WsiSource::HostRefresh),
        );
        let WsiSource::Guest {
            stopping,
            mut trace,
        } = source
        else {
            return acquired;
        };
        if let Some(trace) = &mut trace {
            trace.probe(started, &acquired);
        }
        let mut acquired = acquired?;
        // No WSI image commands have been issued for this frame. Retry only
        // acquisition, keeping the same source, producer and reply ahead of
        // later frames and host redraws. A held image keeps its original fence.
        while matches!(
            acquired,
            Acquired::Unavailable(PresentUnavailable::NotReady | PresentUnavailable::Timeout)
        ) {
            let probe_at = deadline.min(Instant::now() + GUEST_RETRY_STEP);
            while !stopping.load(Ordering::Acquire) {
                let delay = probe_at.saturating_duration_since(Instant::now());
                if delay.is_zero() {
                    break;
                }
                std::thread::park_timeout(delay);
            }
            let stopped = stopping.load(Ordering::Acquire);
            if stopped || Instant::now() >= deadline {
                if let Some(trace) = &mut trace {
                    trace.finish(
                        started,
                        if stopped {
                            AcquireEnd::Stopping
                        } else {
                            AcquireEnd::Deadline
                        },
                    );
                }
                break;
            }
            let result =
                self.try_acquire_swapchain_image(id, window_extent, source_srgb, overlay, false);
            if let Some(trace) = &mut trace {
                trace.probe(started, &result);
            }
            acquired = result?;
            if let Acquired::Ready(image) = &mut acquired {
                image.acquire_ns = nanos(started);
            }
        }
        Ok(acquired)
    }

    fn try_acquire_swapchain_image(
        &mut self,
        id: u64,
        window_extent: vk::Extent2D,
        source_srgb: bool,
        overlay: bool,
        host_refresh: bool,
    ) -> Result<Acquired, Error> {
        release_wsi_fences(&self.logical.device, &mut self.graphics.wsi_fences, false);
        let acquire_start = Instant::now();
        let trace = platform::frame_trace::Span::begin(
            "wsi_acquire",
            format_args!(
                "source={id} host_owner={} host_refresh={host_refresh}",
                self.lifetime.owner
            ),
        );
        let acquired = if self
            .graphics
            .present
            .as_ref()
            .is_some_and(|present| present.held.is_some())
        {
            self.poll_held_image(id, acquire_start)
        } else {
            self.acquire_fresh_image(id, window_extent, source_srgb, overlay, acquire_start)
        };
        drop(trace);
        acquired
    }

    fn poll_held_image(&mut self, id: u64, acquire_start: Instant) -> Result<Acquired, Error> {
        let held = self
            .graphics
            .present
            .as_ref()
            .ok_or(Error::Surface)?
            .held
            .ok_or(Error::Phase)?;
        let fence = self
            .graphics
            .present
            .as_ref()
            .ok_or(Error::Surface)?
            .image_fence;
        if !self.image_fence_signaled(fence, 0)? {
            platform::frame_trace::event(
                "wsi_unavailable",
                format_args!("source={id} reason=Held"),
            );
            return Ok(Acquired::Unavailable(PresentUnavailable::Timeout));
        }
        self.reset_image_fence()?;
        let present = self.graphics.present.as_mut().ok_or(Error::Surface)?;
        present.held = None;
        note_released();
        self.ready_image(id, held.index, held.suboptimal, held.slot, acquire_start)
    }

    fn acquire_fresh_image(
        &mut self,
        id: u64,
        window_extent: vk::Extent2D,
        source_srgb: bool,
        overlay: bool,
        acquire_start: Instant,
    ) -> Result<Acquired, Error> {
        let mut rebuilt = false;
        loop {
            if self.graphics.present.is_none() {
                self.recover_guest_swapchain(window_extent, source_srgb)?;
                if self.graphics.present.is_none() {
                    return Ok(Acquired::Unavailable(
                        PresentUnavailable::SurfaceUnavailable,
                    ));
                }
            }
            let slot = self.available_present_slot()?;
            if overlay {
                let present = self.graphics.present.as_ref().ok_or(Error::Surface)?;
                if present.views.len() != present.images.len() {
                    return Err(Error::Unsupported);
                }
            }
            let present = self.graphics.present.as_ref().ok_or(Error::Surface)?;
            if present.image_pending || present.held.is_some() {
                return Err(Error::Phase);
            }
            let fence = present.image_fence;
            let handle = present.handle;
            let images = present.images.len();
            let extent = present.extent;
            let acquired = unsafe {
                present.loader.acquire_next_image(
                    handle,
                    // An unmapped or covered window may withhold images.
                    // This call must return; the fence carries the real release.
                    0,
                    vk::Semaphore::null(),
                    fence,
                )
            };
            match acquired {
                Ok((index, suboptimal)) => {
                    self.graphics
                        .present
                        .as_mut()
                        .ok_or(Error::Surface)?
                        .image_pending = true;
                    if !self.image_fence_signaled(fence, FRESH_WAIT_NS)? {
                        self.graphics.present.as_mut().ok_or(Error::Surface)?.held =
                            Some(HeldImage {
                                index,
                                suboptimal,
                                slot,
                            });
                        note_held();
                        platform::frame_trace::event(
                            "wsi_unavailable",
                            format_args!("source={id} reason=ReleasePending index={index}"),
                        );
                        return Ok(Acquired::Unavailable(PresentUnavailable::Timeout));
                    }
                    self.reset_image_fence()?;
                    return self.ready_image(id, index, suboptimal, slot, acquire_start);
                }
                Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                    self.retire_guest_swapchain()?;
                    if rebuilt {
                        return Ok(Acquired::Unavailable(PresentUnavailable::OutOfDate));
                    }
                    rebuilt = true;
                }
                Err(vk::Result::ERROR_SURFACE_LOST_KHR) => {
                    self.invalidate_lost_surface()?;
                    if rebuilt {
                        return Ok(Acquired::Unavailable(
                            PresentUnavailable::SurfaceUnavailable,
                        ));
                    }
                    rebuilt = true;
                }
                Err(vk::Result::TIMEOUT) => {
                    platform::frame_trace::event(
                        "wsi_unavailable",
                        format_args!("source={id} reason=Timeout"),
                    );
                    return Ok(Acquired::Unavailable(PresentUnavailable::Timeout));
                }
                Err(vk::Result::NOT_READY) => {
                    platform::frame_trace::event(
                        "wsi_unavailable",
                        format_args!("source={id} reason=NotReady"),
                    );
                    return Ok(Acquired::Unavailable(PresentUnavailable::NotReady));
                }
                Err(result) => {
                    eprintln!(
                        "vk present: acquire_next_image failed: {result:?} ({}), guest_image={id}, swapchain_images={}, extent={}x{}, requested={}x{}",
                        result.as_raw(),
                        images,
                        extent.width,
                        extent.height,
                        window_extent.width,
                        window_extent.height
                    );
                    self.lifetime.faulted.store(true, Ordering::Release);
                    return Err(Error::Present {
                        stage: "acquire_next_image",
                        result: result.as_raw(),
                    });
                }
            }
        }
    }

    fn ready_image(
        &mut self,
        id: u64,
        index: u32,
        suboptimal: bool,
        slot: usize,
        acquire_start: Instant,
    ) -> Result<Acquired, Error> {
        let acquire_ns = nanos(acquire_start);
        platform::frame_trace::event(
            "wsi_acquired",
            format_args!("source={id} index={index} slot={slot} acquire_ns={acquire_ns}"),
        );
        Ok(Acquired::Ready(ReadyImage {
            index,
            suboptimal,
            slot,
            acquire_ns,
        }))
    }

    fn image_fence_signaled(&self, fence: vk::Fence, timeout_ns: u64) -> Result<bool, Error> {
        match unsafe {
            self.logical
                .device
                .wait_for_fences(&[fence], true, timeout_ns)
        } {
            Ok(()) => Ok(true),
            Err(vk::Result::TIMEOUT) => Ok(false),
            Err(result) => {
                self.lifetime.faulted.store(true, Ordering::Release);
                Err(Error::Present {
                    stage: "wait_acquire_fence",
                    result: result.as_raw(),
                })
            }
        }
    }

    fn reset_image_fence(&mut self) -> Result<(), Error> {
        let present = self.graphics.present.as_mut().ok_or(Error::Surface)?;
        let fence = present.image_fence;
        if let Err(result) = unsafe { self.logical.device.reset_fences(&[fence]) } {
            self.lifetime.faulted.store(true, Ordering::Release);
            return Err(Error::Present {
                stage: "reset_acquire_fence",
                result: result.as_raw(),
            });
        }
        self.graphics
            .present
            .as_mut()
            .ok_or(Error::Surface)?
            .image_pending = false;
        Ok(())
    }
}

pub(in crate::gpu::game) fn release_wsi_fences(
    device: &ash::Device,
    fences: &mut Vec<vk::Fence>,
    teardown: bool,
) {
    let mut index = 0;
    while index < fences.len() {
        match unsafe { device.get_fence_status(fences[index]) } {
            Ok(true) => {
                let fence = fences.swap_remove(index);
                unsafe { device.destroy_fence(fence, None) };
            }
            Ok(false) => index += 1,
            Err(result) => {
                eprintln!("vk present: acquire fence status {result:?}; left outstanding");
                index += 1;
            }
        }
    }
    if teardown && !fences.is_empty() {
        eprintln!(
            "vk present: {} acquire fence(s) still pending at teardown; not destroyed",
            fences.len()
        );
        fences.clear();
    }
}

fn note_held() {
    let count = HELD.fetch_add(1, Ordering::Relaxed);
    if count < 16 {
        eprintln!(
            "vk present: swapchain image was not released within 1 ms (window hidden?); no queue wait, later presents poll this image"
        );
    }
}

fn note_released() {
    let count = RELEASED.fetch_add(1, Ordering::Relaxed);
    if count < 16 {
        eprintln!("vk present: held swapchain image was released; frames are shown again");
    }
}

static HELD: AtomicU32 = AtomicU32::new(0);
static RELEASED: AtomicU32 = AtomicU32::new(0);
