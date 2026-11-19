//! One native FIFO swapchain, fed directly by the guest graphics queue.

mod blit;
mod driver;
mod frame;
mod observation;
mod overlay;
mod swapchain;
mod window;

use crate::{Device, Error, Submission, Surface, context::Context};
use ash::vk;
use blit::Blit;
use driver::{Health, Job};
use observation::Publish;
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
    Scheduled(Submission),
    Skipped(PresentUnavailable),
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
    pub window: u64,
    pub source: u64,
    pub copy: u64,
    pub acquire_ns: u64,
    pub present_ns: u64,
    pub verdict_ns: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Geometry {
    source: vk::Extent3D,
    target: vk::Extent2D,
    crop: Option<[u32; 4]>,
}

pub struct Presenter {
    ctx: Arc<Context>,
    chain: Option<Swapchain>,
    surface_lost: bool,
    renew_after: Option<Instant>,
    next_id: u64,
    filter: Option<(vk::Format, vk::Filter)>,
    blit: Option<(Geometry, Blit)>,
}

impl Presenter {
    pub(crate) fn new(ctx: &Arc<Context>) -> Result<Self, Error> {
        ctx.window
            .as_ref()
            .ok_or(Error::Invalid("no native window on this device"))?
            .claim()?;
        Ok(Self {
            ctx: ctx.clone(),
            chain: None,
            surface_lost: false,
            renew_after: None,
            next_id: 1,
            filter: None,
            blit: None,
        })
    }

    pub fn present(
        &mut self,
        device: &mut Device,
        source: &Surface,
        window: u64,
        size: [u32; 2],
        crop: Option<[u32; 4]>,
        interval: u32,
        overlay: Option<PresentOverlay<'_>>,
        publish: Publish,
    ) -> Result<PresentOutcome, Error> {
        if !Arc::ptr_eq(&self.ctx, device.context()) || !Arc::ptr_eq(&self.ctx, &source.0.ctx) {
            return Err(Error::WrongDevice);
        }
        if let Some(chain) = &mut self.chain {
            match chain
                .driver
                .as_ref()
                .expect("swapchain owns WSI workers")
                .health()
            {
                Health::Available => {}
                Health::OutOfDate => chain.invalid = true,
                Health::SurfaceLost => self.surface_lost = true,
                Health::Failed(detail) => {
                    return Err(Error::Loader(format!("native presentation: {detail}")));
                }
            }
        }
        if size.contains(&0) {
            return Ok(PresentOutcome::Skipped(PresentUnavailable::Hidden));
        }
        let srgb = matches!(
            source.0.format,
            vk::Format::R8G8B8A8_SRGB
                | vk::Format::B8G8R8A8_SRGB
                | vk::Format::A8B8G8R8_SRGB_PACK32
        );
        if self.surface_lost {
            self.chain = None;
            if self.renew_after.is_some_and(|at| at > Instant::now()) {
                return Ok(PresentOutcome::Skipped(PresentUnavailable::SurfaceLost));
            }
            self.renew_after = Some(Instant::now() + Duration::from_millis(250));
            let window = self.ctx.window.as_ref().expect("presenter owns window");
            if !window.renew(self.ctx.physical, self.ctx.present_family())? {
                return Ok(PresentOutcome::Skipped(PresentUnavailable::SurfaceLost));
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
                    return Ok(PresentOutcome::Skipped(PresentUnavailable::OutOfDate));
                }
                Err(Error::Vulkan(vk::Result::ERROR_SURFACE_LOST_KHR)) => {
                    self.surface_lost = true;
                    return Ok(PresentOutcome::Skipped(PresentUnavailable::SurfaceLost));
                }
                Err(e) => return Err(e),
            };
        }
        let Some(chain) = self.chain.as_mut() else {
            return Ok(PresentOutcome::Skipped(PresentUnavailable::Hidden));
        };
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
            return Ok(PresentOutcome::Skipped(PresentUnavailable::AcquireTimeout));
        };
        let slot_wait = acquired_at.elapsed();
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
        let acquired_at = Instant::now();
        let index = match unsafe {
            chain.api.acquire_next_image(
                chain.handle,
                WSI_TIMEOUT.saturating_sub(slot_wait).as_nanos() as u64,
                frame.acquired,
                frame.acquire_fence,
            )
        } {
            Ok((index, _)) => index,
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                chain.invalid = true;
                return Ok(PresentOutcome::Skipped(PresentUnavailable::OutOfDate));
            }
            Err(vk::Result::ERROR_SURFACE_LOST_KHR) => {
                self.surface_lost = true;
                return Ok(PresentOutcome::Skipped(PresentUnavailable::SurfaceLost));
            }
            Err(vk::Result::TIMEOUT | vk::Result::NOT_READY) => {
                return Ok(PresentOutcome::Skipped(PresentUnavailable::AcquireTimeout));
            }
            Err(e) => return Err(e.into()),
        };
        let acquire_ns =
            u64::try_from((slot_wait + acquired_at.elapsed()).as_nanos()).unwrap_or(u64::MAX);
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
        let producer = device.present_fault_dependency();
        let receipt =
            device.submit_present(frame.cmd, frame.acquired, frame.ready, frame.copy_fence)?;
        frame.source = Some(source.clone());
        chain
            .driver
            .as_ref()
            .expect("swapchain owns WSI workers")
            .request(Job {
                flight: frame.flight.clone(),
                ready: frame.ready,
                fence: frame.present_fence,
                index,
                id,
                window,
                source: source.identity(),
                copy: receipt.value(),
                acquire_ns,
                interval,
                producer,
                observe: publish,
            })?;
        chain.invalid = false;
        Ok(PresentOutcome::Scheduled(receipt))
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
