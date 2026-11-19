//! One native FIFO swapchain, fed directly by the guest graphics queue.

mod blit;
mod frame;
mod overlay;
mod swapchain;
mod window;

use crate::{Device, Error, Submission, Surface, context::Context};
use ash::vk;
use blit::Blit;
pub use overlay::PresentOverlay;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use swapchain::{Swapchain, format_features};
pub use window::WindowConfig;
pub(crate) use window::WindowSurface;
const WSI_TIMEOUT: Duration = Duration::from_millis(50);

/// The receipt is for the GPU read of the guest texture, never for display.
pub enum PresentOutcome {
    Queued { id: u64, copy: Submission },
    Skipped(PresentUnavailable, Option<Submission>),
}

#[derive(Clone, Copy, Debug)]
pub enum PresentUnavailable {
    Hidden,
    OutOfDate,
    SurfaceLost,
    AcquireTimeout,
}

/// Reported only after the presentation engine observes the queued present ID.
/// The timestamp is our observation time, not a scanout timestamp.
#[derive(Clone, Copy, Debug)]
pub struct PresentSample {
    pub id: u64,
    pub acquire_ns: u64,
    pub present_ns: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Geometry {
    source: vk::Extent3D,
    target: vk::Extent2D,
    crop: Option<[u32; 4]>,
}

pub struct Presenter {
    ctx: Arc<Context>,
    wait: ash::khr::present_wait::Device,
    chain: Option<Swapchain>,
    surface_lost: bool,
    renew_after: Option<Instant>,
    next_id: u64,
    filter: Option<(vk::Format, vk::Filter)>,
    blit: Option<(Geometry, Blit)>,
    pacing: Option<Instant>,
}

impl Presenter {
    pub(crate) fn new(ctx: &Arc<Context>) -> Result<Self, Error> {
        ctx.window
            .as_ref()
            .ok_or(Error::Invalid("no native window on this device"))?
            .claim()?;
        Ok(Self {
            ctx: ctx.clone(),
            wait: ash::khr::present_wait::Device::new(&ctx.instance, &ctx.vk),
            chain: None,
            surface_lost: false,
            renew_after: None,
            next_id: 1,
            filter: None,
            blit: None,
            pacing: None,
        })
    }

    /// Drain consecutive observed ids in FIFO order without waiting for a
    /// render, refresh or scanout. A WSI retirement fence is not a display.
    pub fn observe(&mut self, mut publish: impl FnMut(PresentSample)) -> Result<(), Error> {
        let Some(chain) = self.chain.as_mut() else {
            return Ok(());
        };
        while let Some(sample) = chain.observations.front().copied() {
            match unsafe { self.wait.wait_for_present(chain.handle, sample.id, 0) } {
                Ok(()) => publish(sample),
                Err(vk::Result::TIMEOUT) => return Ok(()),
                Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                    eprintln!(
                        "nvn: presentation id {} not observed before resize",
                        sample.id
                    );
                }
                Err(vk::Result::ERROR_SURFACE_LOST_KHR) => {
                    self.surface_lost = true;
                    chain.observations.clear();
                    return Ok(());
                }
                Err(e) => return Err(e.into()),
            }
            chain.observations.pop_front();
        }
        Ok(())
    }

    pub fn present(
        &mut self,
        device: &mut Device,
        source: &Surface,
        size: [u32; 2],
        crop: Option<[u32; 4]>,
        interval: u32,
        overlay: Option<PresentOverlay<'_>>,
        publish: impl FnMut(PresentSample),
    ) -> Result<PresentOutcome, Error> {
        if !Arc::ptr_eq(&self.ctx, device.context()) || !Arc::ptr_eq(&self.ctx, &source.0.ctx) {
            return Err(Error::WrongDevice);
        }
        if size.contains(&0) {
            self.pacing = None;
            self.observe(publish)?;
            return Ok(PresentOutcome::Skipped(PresentUnavailable::Hidden, None));
        }
        let srgb = matches!(
            source.0.format,
            vk::Format::R8G8B8A8_SRGB
                | vk::Format::B8G8R8A8_SRGB
                | vk::Format::A8B8G8R8_SRGB_PACK32
        );
        self.observe(publish)?;
        if self.surface_lost {
            self.chain = None;
            if self.renew_after.is_some_and(|at| at > Instant::now()) {
                return Ok(PresentOutcome::Skipped(
                    PresentUnavailable::SurfaceLost,
                    None,
                ));
            }
            self.renew_after = Some(Instant::now() + Duration::from_millis(250));
            let window = self.ctx.window.as_ref().expect("presenter owns window");
            if !window.renew(self.ctx.physical, self.ctx.family)? {
                return Ok(PresentOutcome::Skipped(
                    PresentUnavailable::SurfaceLost,
                    None,
                ));
            }
            self.surface_lost = false;
        }
        if self
            .chain
            .as_ref()
            .is_none_or(|c| c.requested != size || c.srgb != srgb || c.invalid)
        {
            self.chain = None;
            let window = self.ctx.window.as_ref().expect("presenter owns window");
            self.chain = match Swapchain::new(&self.ctx, window, size, srgb) {
                Ok(chain) => chain,
                Err(Error::Vulkan(vk::Result::ERROR_OUT_OF_DATE_KHR)) => {
                    return Ok(PresentOutcome::Skipped(PresentUnavailable::OutOfDate, None));
                }
                Err(Error::Vulkan(vk::Result::ERROR_SURFACE_LOST_KHR)) => {
                    self.surface_lost = true;
                    return Ok(PresentOutcome::Skipped(
                        PresentUnavailable::SurfaceLost,
                        None,
                    ));
                }
                Err(e) => return Err(e),
            };
        }
        let Some(chain) = self.chain.as_mut() else {
            return Ok(PresentOutcome::Skipped(PresentUnavailable::Hidden, None));
        };
        if interval > 1 {
            // VI exposes fixed 60 Hz ticks. FIFO already enforces single
            // refresh submission; only an explicit multi-tick interval paces.
            let now = Instant::now();
            let period = Duration::from_nanos(u64::from(interval) * 1_000_000_000 / 60);
            let next = self.pacing.map_or(now, |last| (last + period).max(now));
            if next > now {
                std::thread::sleep(next - now);
            }
            self.pacing = Some(next);
        } else {
            self.pacing = None;
        }
        if self
            .filter
            .is_none_or(|(format, _)| format != source.0.format)
        {
            let flags = format_features(&self.ctx, source.0.format);
            if !flags.contains(vk::FormatFeatureFlags::BLIT_SRC) {
                return Err(Error::Invalid("surface format cannot blit to swapchain"));
            }
            let filter = if flags.contains(vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR) {
                vk::Filter::LINEAR
            } else {
                vk::Filter::NEAREST
            };
            self.filter = Some((source.0.format, filter));
        }
        let geometry = Geometry {
            source: source.0.extent,
            target: chain.extent,
            crop,
        };
        if self
            .blit
            .as_ref()
            .is_none_or(|(previous, _)| *previous != geometry)
        {
            self.blit = Some((geometry, Blit::new(geometry.source, geometry.target, crop)?));
        }
        let id = self.next_id;
        self.next_id = id
            .checked_add(1)
            .ok_or(Error::Invalid("presentation id exhausted"))?;
        let acquired_at = Instant::now();
        let Some(slot) = chain.frame_index(WSI_TIMEOUT.as_nanos() as u64)? else {
            return Ok(PresentOutcome::Skipped(
                PresentUnavailable::AcquireTimeout,
                None,
            ));
        };
        let paint = overlay
            .map(|frame| {
                chain
                    .overlay
                    .as_mut()
                    .expect("swapchain owns overlay")
                    .prepare(frame, slot)
            })
            .transpose()?;
        let frame = &mut chain.slots[slot];
        let index = match unsafe {
            chain.api.acquire_next_image(
                chain.handle,
                WSI_TIMEOUT.saturating_sub(acquired_at.elapsed()).as_nanos() as u64,
                frame.acquired,
                frame.acquire_fence,
            )
        } {
            Ok((index, _)) => index,
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                chain.invalid = true;
                return Ok(PresentOutcome::Skipped(PresentUnavailable::OutOfDate, None));
            }
            Err(vk::Result::ERROR_SURFACE_LOST_KHR) => {
                self.surface_lost = true;
                return Ok(PresentOutcome::Skipped(
                    PresentUnavailable::SurfaceLost,
                    None,
                ));
            }
            Err(vk::Result::TIMEOUT | vk::Result::NOT_READY) => {
                return Ok(PresentOutcome::Skipped(
                    PresentUnavailable::AcquireTimeout,
                    None,
                ));
            }
            Err(e) => return Err(e.into()),
        };
        let acquire_ns = nanos(acquired_at);
        frame.acquired_image = true;
        // If recording or submission fails, the still-acquired image and
        // semaphore have to leave with the chain, never return to the ring.
        chain.invalid = true;
        self.blit.as_ref().unwrap().1.record(
            &self.ctx,
            frame.cmd,
            source,
            chain.images[index as usize],
            self.filter.unwrap().1,
            paint.map(|paint| {
                (
                    chain.overlay.as_ref().expect("swapchain owns overlay"),
                    paint,
                    chain.views[index as usize],
                )
            }),
        )?;
        let receipt =
            device.submit_present(frame.cmd, frame.acquired, frame.ready, frame.copy_fence)?;
        frame.source = Some(source.clone());

        let handles = [chain.handle];
        let fences = [frame.present_fence];
        let ids = [id];
        let indices = [index];
        let waits = [frame.ready];
        let mut fence = vk::SwapchainPresentFenceInfoEXT::default().fences(&fences);
        let mut id_info = vk::PresentIdKHR::default().present_ids(&ids);
        let info = vk::PresentInfoKHR::default()
            .swapchains(&handles)
            .image_indices(&indices)
            .wait_semaphores(&waits)
            .push_next(&mut fence)
            .push_next(&mut id_info);
        let present_at = Instant::now();
        let result = unsafe { chain.api.queue_present(self.ctx.queue, &info) };
        match result {
            Ok(_) => {
                frame.present_pending = true;
                chain.invalid = false;
                chain.observations.push_back(PresentSample {
                    id,
                    acquire_ns,
                    present_ns: nanos(present_at),
                });
                Ok(PresentOutcome::Queued { id, copy: receipt })
            }
            // These errors reject display but the present queue operations
            // are still enqueued. Retain the fence and semaphore until WSI
            // relinquishes them; the GPU read of the guest texture also real.
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                frame.present_pending = true;
                Ok(PresentOutcome::Skipped(
                    PresentUnavailable::OutOfDate,
                    Some(receipt),
                ))
            }
            Err(vk::Result::ERROR_SURFACE_LOST_KHR) => {
                frame.present_pending = true;
                self.surface_lost = true;
                Ok(PresentOutcome::Skipped(
                    PresentUnavailable::SurfaceLost,
                    Some(receipt),
                ))
            }
            Err(e) => Err(e.into()),
        }
    }
}

impl Drop for Presenter {
    fn drop(&mut self) {
        self.chain = None;
        if let Some(window) = &self.ctx.window {
            window.release();
        }
    }
}

fn nanos(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX)
}
