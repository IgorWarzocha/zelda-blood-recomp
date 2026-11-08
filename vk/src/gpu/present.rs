//! Acquire, submit, and present one frame.

use ash::vk;

use super::frame;
use super::session::Session;
use super::surface;
use super::swapchain::Swapchain;
use super::window;
use crate::error::Error;

#[derive(Clone, Debug, PartialEq)]
pub struct Presented {
    pub device: String,
    pub width: u32,
    pub height: u32,
    pub center: [u8; 4],
    pub stamp: u32,
    pub desktop: bool,
}

impl Presented {
    pub fn verified(&self) -> bool {
        self.width > 0
            && self.height > 0
            && self.center == [0, 255, 0, 255]
            && self.stamp == 0xA11C_E500
    }
}

impl Session {
    pub(crate) fn frame(&mut self, fence: u64) -> Result<Presented, Error> {
        self.step = "present";
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            return self.present_desktop(fence);
        }
        let swapchain = self.swapchain_copy();
        self.present_swapchain(&swapchain, false, fence)
    }
}

impl Session {
    fn present_desktop(&mut self, fence: u64) -> Result<Presented, Error> {
        let physical = self.adapter.physical;
        let family = self.logical.family;
        window::with_window(|display, handle| {
            let surface = surface::from_window(self.instance(), display, handle)?;
            let supported = unsafe {
                self.instance()
                    .surface
                    .get_physical_device_surface_support(physical, family, surface)
            }
            .unwrap_or(false);
            if !supported {
                self.instance().destroy_surface(surface);
                return Err(Error::Surface);
            }
            let swapchain =
                match Swapchain::create(self.instance(), &self.logical, physical, surface) {
                    Ok(swapchain) => swapchain,
                    Err(err) => {
                        self.instance().destroy_surface(surface);
                        return Err(err);
                    }
                };
            let presented = self.present_swapchain(&swapchain, true, fence);
            swapchain.destroy(&self.logical);
            self.instance().destroy_surface(surface);
            presented
        })
    }

    fn present_swapchain(
        &mut self,
        swapchain: &Swapchain,
        desktop: bool,
        fence: u64,
    ) -> Result<Presented, Error> {
        let index = self.acquire(swapchain)?;
        let image = swapchain.images[index as usize];
        let copy = swapchain.usage.contains(vk::ImageUsageFlags::TRANSFER_DST);
        self.begin()?;
        let recorded = match frame::record(
            &self.logical.device,
            self.logical.command,
            &mut self.target,
            &self.readback,
            &self.stamp,
            &self.pipelines,
            image,
            swapchain.extent,
            swapchain.format,
            copy,
        ) {
            Ok(recorded) => recorded,
            Err(err) => {
                self.reset_command();
                return Err(err);
            }
        };
        if let Err(err) = self.end() {
            self.reset_command();
            return Err(err);
        }
        let value = self.sync.value(fence);
        let submitted = self.sync.submit(
            &self.logical.device,
            self.logical.queue,
            self.logical.command,
            value,
            true,
            true,
        );
        if let Some(view) = recorded.direct_view {
            unsafe { self.logical.device.destroy_image_view(view, None) };
        }
        submitted?;
        let presented = self.read_presented(swapchain, desktop)?;
        self.queue_present(swapchain, index)?;
        Ok(presented)
    }

    fn acquire(&self, swapchain: &Swapchain) -> Result<u32, Error> {
        match unsafe {
            self.logical.swapchain.acquire_next_image(
                swapchain.handle,
                5_000_000_000,
                self.sync.acquire,
                vk::Fence::null(),
            )
        } {
            Ok((index, _)) => Ok(index),
            Err(result) => {
                eprintln!("vk acquire: {result:?}");
                Err(Error::Present)
            }
        }
    }

    fn queue_present(&self, swapchain: &Swapchain, index: u32) -> Result<(), Error> {
        let info = vk::PresentInfoKHR::default()
            .wait_semaphores(std::slice::from_ref(&self.sync.ready))
            .swapchains(std::slice::from_ref(&swapchain.handle))
            .image_indices(std::slice::from_ref(&index));
        unsafe {
            self.logical
                .swapchain
                .queue_present(self.logical.queue, &info)
        }
        .map(|_| ())
        .map_err(|result| {
            eprintln!("vk present: {result:?}");
            Error::Present
        })
    }

    fn read_presented(&self, swapchain: &Swapchain, desktop: bool) -> Result<Presented, Error> {
        let pixels = self.readback.bytes(&self.logical.device)?;
        let stamp_bytes = self.stamp.bytes(&self.logical.device)?;
        let center = center_pixel(&pixels, self.target.extent.width, self.target.extent.height);
        let stamp = stamp_bytes
            .get(..4)
            .map(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
            .unwrap_or(0);
        Ok(Presented {
            device: self.adapter.name.clone(),
            width: swapchain.extent.width,
            height: swapchain.extent.height,
            center,
            stamp,
            desktop,
        })
    }
}

fn center_pixel(pixels: &[u8], width: u32, height: u32) -> [u8; 4] {
    let x = width / 2;
    let y = height / 2;
    let index = ((y * width + x) * 4) as usize;
    pixels
        .get(index..index + 4)
        .map(|pixel| [pixel[0], pixel[1], pixel[2], pixel[3]])
        .unwrap_or([0, 0, 0, 0])
}
