//! Copies the guest's actual present image to the existing host window.
mod acquire;
mod blit;
mod host;
mod source;
mod swapchain;
use super::{GameRenderer, PresentOverlay, PresentTimings, graphics::command::image_barrier};
use crate::Error;
pub(in crate::gpu::game) use acquire::release_wsi_fences;
use ash::vk;
pub(super) use host::HostPresenter;
pub use host::install_host_overlay_hooks;
use std::{sync::atomic::AtomicBool, time::Instant};

/// Bounded physical present overlap, shared with guest queue backpressure.
pub const MAX_PRESENTS_IN_FLIGHT: usize = 4;
pub(super) const PRESENT_SLOTS: usize = MAX_PRESENTS_IN_FLIGHT;

enum WsiSource<'a> {
    Guest {
        stopping: &'a AtomicBool,
        trace: Option<&'a mut acquire::GuestAcquireTrace>,
    },
    HostRefresh,
}

struct PresentSlot {
    submitted: Option<super::Submitted>,
}

/// One acquired swapchain image whose release fence has not signaled yet.
#[derive(Clone, Copy)]
struct HeldImage {
    index: u32,
    suboptimal: bool,
    slot: usize,
}

pub(super) fn srgb_encoded_format(format: vk::Format) -> bool {
    matches!(
        format,
        vk::Format::R8G8B8A8_SRGB
            | vk::Format::B8G8R8A8_SRGB
            | vk::Format::A8B8G8R8_SRGB_PACK32
            | vk::Format::R8G8B8_SRGB
            | vk::Format::B8G8R8_SRGB
    )
}

/// Host display availability is independent of guest GPU job completion.
#[derive(Clone, Copy, Debug)]
pub enum PresentOutcome<T> {
    /// The host accepted the image for presentation (not a scanout timestamp).
    Displayed(T),
    NotDisplayed(PresentUnavailable),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PresentUnavailable {
    Timeout,
    NotReady,
    OutOfDate,
    SurfaceUnavailable,
}

impl<T> PresentOutcome<T> {
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> PresentOutcome<U> {
        match self {
            Self::Displayed(value) => PresentOutcome::Displayed(f(value)),
            Self::NotDisplayed(reason) => PresentOutcome::NotDisplayed(reason),
        }
    }
}

pub(super) struct Present {
    loader: ash::khr::swapchain::Device,
    handle: vk::SwapchainKHR,
    images: Vec<vk::Image>,
    initialized: Vec<bool>,
    ready: Vec<vk::Semaphore>,
    /// Last blit/overlay submission that wrote each swapchain image and signaled
    /// its per-image `ready` semaphore. Under MAILBOX + explicit sync, the
    /// compositor can drop an unpresented image and signal its release fence
    /// before that submission completes on the GPU.
    image_submitted: Vec<Option<super::Submitted>>,
    slots: Vec<PresentSlot>,
    next_slot: usize,
    /// Signaled by the presentation engine when the acquired image may be used.
    /// Never waited on a queue: that wait stalls later submissions, including
    /// guest work when this owner shares the only graphics queue.
    image_fence: vk::Fence,
    /// `vkAcquireNextImageKHR` has taken `image_fence` and it has not been reset.
    image_pending: bool,
    held: Option<HeldImage>,
    views: Vec<vk::ImageView>,
    format: vk::Format,
    extent: vk::Extent2D,
    requested: vk::Extent2D,
}
impl Present {
    pub(super) fn destroy(self, device: &ash::Device, abandoned: &mut Vec<vk::Fence>) {
        if self.image_pending {
            // The presentation engine may never signal a fence for an image
            // from a swapchain that is going away. Destroying it is invalid.
            abandoned.push(self.image_fence);
        } else if self.image_fence != vk::Fence::null() {
            unsafe { device.destroy_fence(self.image_fence, None) };
        }
        for semaphore in self.ready {
            unsafe { device.destroy_semaphore(semaphore, None) };
        }
        for view in self.views {
            unsafe { device.destroy_image_view(view, None) };
        }
        unsafe { self.loader.destroy_swapchain(self.handle, None) };
    }
}
impl GameRenderer {
    pub fn present_guest(
        &mut self,
        id: u64,
        crop: vk::Rect2D,
        window_extent: vk::Extent2D,
    ) -> Result<PresentOutcome<()>, Error> {
        self.present_guest_overlay(id, crop, window_extent, None)
            .map(|outcome| outcome.map(|_| ()))
    }

    pub fn present_guest_overlay(
        &mut self,
        id: u64,
        crop: vk::Rect2D,
        window_extent: vk::Extent2D,
        overlay: Option<&PresentOverlay>,
    ) -> Result<PresentOutcome<PresentTimings>, Error> {
        self.present_on_host(id, crop, window_extent, overlay, true, false)
    }

    /// Consume an immutable source whose guest frame boundary was already
    /// recorded. The host owner retains it through its last physical read.
    pub fn present_owned_retained_overlay(
        &mut self,
        id: u64,
        crop: vk::Rect2D,
        window_extent: vk::Extent2D,
        overlay: Option<&PresentOverlay>,
    ) -> Result<PresentOutcome<PresentTimings>, Error> {
        self.present_on_host(id, crop, window_extent, overlay, false, true)
    }

    fn present_host_image_overlay(
        &mut self,
        id: u64,
        crop: vk::Rect2D,
        window_extent: vk::Extent2D,
        overlay: Option<&PresentOverlay>,
        source: WsiSource<'_>,
    ) -> Result<PresentOutcome<PresentTimings>, Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let image = self.graphics.images.get(&id).ok_or(Error::Missing)?;
        let source_srgb = srgb_encoded_format(image.format);
        if image.aspect != vk::ImageAspectFlags::COLOR
            || image.layers != 1
            || image.extent.depth != 1
        {
            return Err(Error::Unsupported);
        }
        if !image.initialized[0].contains(vk::ImageAspectFlags::COLOR) {
            return Err(Error::Missing);
        }
        if crop.offset.x < 0
            || crop.offset.y < 0
            || crop.extent.width == 0
            || crop.extent.height == 0
            || (crop.offset.x as u32)
                .checked_add(crop.extent.width)
                .is_none_or(|n| n > image.extent.width || n > i32::MAX as u32)
            || (crop.offset.y as u32)
                .checked_add(crop.extent.height)
                .is_none_or(|n| n > image.extent.height || n > i32::MAX as u32)
        {
            return Err(Error::Memory);
        }
        let properties = self.logical.formats.format(image.format);
        if !properties.optimal_tiling_features.contains(
            vk::FormatFeatureFlags::BLIT_SRC | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR,
        ) {
            return Err(Error::Unsupported);
        }
        if window_extent.width == 0 || window_extent.height == 0 {
            return Ok(PresentOutcome::NotDisplayed(
                PresentUnavailable::SurfaceUnavailable,
            ));
        }
        // This owner's commands and timeline contain host work only.
        self.flush_recorded("pre-wsi-prefix")?;
        if self.graphics.present.as_ref().is_some_and(|p| {
            p.requested != window_extent || srgb_encoded_format(p.format) != source_srgb
        }) {
            self.retire_guest_swapchain()?;
        }
        let acquire::ReadyImage {
            index,
            suboptimal,
            slot,
            acquire_ns,
        } = match self.acquire_swapchain_image(
            id,
            window_extent,
            source_srgb,
            overlay.is_some(),
            source,
        )? {
            acquire::Acquired::Ready(image) => image,
            acquire::Acquired::Unavailable(reason) => {
                return Ok(PresentOutcome::NotDisplayed(reason));
            }
        };
        // The image is acquired and its release fence has been reset. A failure
        // before present consumes it poisons the renderer: that image cannot be
        // acquired again on this swapchain.
        let blit = (|| {
            let previous = self
                .graphics
                .present
                .as_ref()
                .ok_or(Error::Surface)?
                .image_submitted[index as usize];
            if let Some(ticket) = previous {
                let completed = self.poll_completed()?;
                if !completed.covers(ticket) {
                    let _wait = platform::frame_trace::Span::begin(
                        "present_image_wait",
                        format_args!("index={index} ticket={ticket:?}"),
                    );
                    self.wait_submitted(ticket)?;
                }
                self.graphics
                    .present
                    .as_mut()
                    .ok_or(Error::Surface)?
                    .image_submitted[index as usize] = None;
            }
            if let Some(overlay) = overlay {
                let format = self.graphics.present.as_ref().ok_or(Error::Surface)?.format;
                self.prepare_overlay(slot, overlay, format)?;
            }
            self.blit_guest(id, crop, index, slot, overlay.is_some())
        })();
        if let Err(error) = blit {
            self.lifetime
                .faulted
                .store(true, std::sync::atomic::Ordering::Release);
            return Err(error);
        }
        let ready = self.graphics.present.as_ref().ok_or(Error::Surface)?.ready[index as usize];
        let submitted = self
            .flush_recorded_sync(None, Some(ready), "inline", "wsi-image")?
            .ok_or(Error::Phase)?
            .submitted();
        let present = self.graphics.present.as_mut().ok_or(Error::Surface)?;
        present.slots[slot].submitted = Some(submitted);
        present.image_submitted[index as usize] = Some(submitted);
        present.next_slot = (slot + 1) % present.slots.len();
        let present_start = Instant::now();
        let present = self.graphics.present.as_ref().ok_or(Error::Surface)?;
        let handles = [present.handle];
        let indices = [index];
        let waits = [present.ready[index as usize]];
        // A present semaphore belongs to the swapchain image, not to a CPU
        // frame slot. Both release-fence acquisition and retirement of
        // `image_submitted[index]` above ensure the previous submission and
        // present wait on `ready[index]` have completed before we signal it again.
        let info = vk::PresentInfoKHR::default()
            .swapchains(&handles)
            .image_indices(&indices)
            .wait_semaphores(&waits);
        let trace = platform::frame_trace::Span::begin(
            "wsi_present",
            format_args!("source={id} index={index} submitted={submitted:?}"),
        );
        let result = {
            let _queue_access = self
                .logical
                .queue_access
                .lock()
                .map_err(|_| Error::Device)?;
            unsafe { present.loader.queue_present(self.queue, &info) }
        };
        drop(trace);
        platform::frame_trace::event(
            "wsi_result",
            format_args!("source={id} index={index} submitted={submitted:?} result={result:?}"),
        );
        if let Err(vk::Result::ERROR_SURFACE_LOST_KHR) = result {
            self.invalidate_lost_surface()?;
            return Ok(PresentOutcome::NotDisplayed(
                PresentUnavailable::SurfaceUnavailable,
            ));
        }
        let stale =
            suboptimal || matches!(result, Ok(true) | Err(vk::Result::ERROR_OUT_OF_DATE_KHR));
        if stale {
            self.retire_guest_swapchain()?;
        }
        let present_ns = nanos(present_start);
        let vram_usage_budget = if overlay.is_some() {
            self.device_memory_budget()
        } else {
            None
        };
        match result {
            Ok(_) => Ok(PresentOutcome::Displayed(PresentTimings {
                acquire_ns,
                present_ns,
                vram_usage_budget,
                gpu_frame_ns: None,
            })),
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                Ok(PresentOutcome::NotDisplayed(PresentUnavailable::OutOfDate))
            }
            Err(result) => {
                self.lifetime
                    .faulted
                    .store(true, std::sync::atomic::Ordering::Release);
                eprintln!(
                    "vk present: queue_present failed: {result:?} ({}), guest_image={id}, swapchain_image={index}, requested={}x{}",
                    result.as_raw(),
                    window_extent.width,
                    window_extent.height
                );
                Err(Error::Present {
                    stage: "queue_present",
                    result: result.as_raw(),
                })
            }
        }
    }

    fn recover_guest_swapchain(
        &mut self,
        window_extent: vk::Extent2D,
        source_srgb: bool,
    ) -> Result<(), Error> {
        for _ in 0..2 {
            if self.surface == vk::SurfaceKHR::null() {
                if !self.surface_lost {
                    return Err(Error::Surface);
                }
                if !self.try_replacement_surface()? {
                    return Ok(());
                }
            }
            match self.create_guest_swapchain(window_extent, source_srgb)? {
                Some(present) => {
                    self.graphics.present = Some(present);
                    return Ok(());
                }
                None if self.surface == vk::SurfaceKHR::null() && self.surface_lost => continue,
                None => return Ok(()),
            }
        }
        Ok(())
    }

    pub(super) fn retire_guest_swapchain(&mut self) -> Result<(), Error> {
        // The old swapchain's per-image semaphores can still belong to a
        // previous presentation even when the new acquisition did not succeed.
        if self.graphics.present.is_none() {
            return Ok(());
        }
        let queue_access = self
            .logical
            .queue_access
            .lock()
            .map_err(|_| Error::Device)?;
        if let Err(result) = unsafe { self.logical.device.queue_wait_idle(self.queue) } {
            self.lifetime
                .faulted
                .store(true, std::sync::atomic::Ordering::Release);
            return Err(Error::Present {
                stage: "retire_swapchain_queue_wait_idle",
                result: result.as_raw(),
            });
        }
        if let Some(present) = self.graphics.present.take() {
            present.destroy(&self.logical.device, &mut self.graphics.wsi_fences);
        }
        drop(queue_access);
        Ok(())
    }
}

fn nanos(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX)
}
