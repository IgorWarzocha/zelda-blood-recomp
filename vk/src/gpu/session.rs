//! Discrete RADV session lifetime.
//!
//! `open` returns only after a discrete RADV device, pipelines, and a headless
//! swapchain exist. Integrated graphics never become a device.

use ash::vk;

use super::adapter;
use super::buffer::Buffer;
use super::fence::Timeline;
use super::images::GuestImage;
use super::instance::Loaded;
use super::logical::Logical;
use super::pipeline::Pipelines;
use super::shader::Shaders;
use super::swapchain::Swapchain;
use super::target::{COLOR_FORMAT, ColorTarget};
use crate::error::Error;
use crate::image::Image;

pub(crate) struct Session {
    loaded: Loaded,
    pub(super) adapter: adapter::Adapter,
    pub(super) logical: Logical,
    pub(super) sync: Timeline,
    headless: vk::SurfaceKHR,
    swapchain: Swapchain,
    pub(super) target: ColorTarget,
    pub(super) readback: Buffer,
    pub(super) stamp: Buffer,
    shaders: Shaders,
    pub(super) pipelines: Pipelines,
    guests: Vec<GuestImage>,
    pub(super) step: &'static str,
    released: bool,
}

impl Session {
    pub(crate) fn open() -> Result<Self, Error> {
        let loaded = Loaded::open()?;
        let headless = match loaded.headless_surface() {
            Ok(surface) => surface,
            Err(err) => {
                loaded.destroy();
                return Err(err);
            }
        };
        let adapter = match adapter::select(&loaded, headless) {
            Ok(adapter) => adapter,
            Err(err) => {
                loaded.destroy_surface(headless);
                loaded.destroy();
                return Err(err);
            }
        };
        let logical = match Logical::open(&loaded, &adapter) {
            Ok(logical) => logical,
            Err(err) => {
                loaded.destroy_surface(headless);
                loaded.destroy();
                return Err(err);
            }
        };
        Self::finish(loaded, headless, adapter, logical)
    }

    pub(crate) fn allocate_guest(&mut self, image: &Image) -> Result<(), Error> {
        let guest = GuestImage::create(
            &self.logical.device,
            &self.adapter.memory,
            image,
            self.logical.view_2d,
        )?;
        self.guests.push(guest);
        Ok(())
    }

    pub(crate) fn supports_view_2d(&self) -> bool {
        self.logical.view_2d
    }

    pub(crate) fn name(&self) -> &str {
        &self.adapter.name
    }

    pub(crate) fn step(&self) -> &'static str {
        self.step
    }

    pub(super) fn instance(&self) -> &Loaded {
        &self.loaded
    }

    pub(super) fn swapchain_copy(&self) -> Swapchain {
        Swapchain {
            handle: self.swapchain.handle,
            format: self.swapchain.format,
            extent: self.swapchain.extent,
            images: self.swapchain.images.clone(),
            usage: self.swapchain.usage,
        }
    }

    pub(super) fn begin(&self) -> Result<(), Error> {
        self.reset_command();
        let info = vk::CommandBufferBeginInfo::default()
            .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        unsafe {
            self.logical
                .device
                .begin_command_buffer(self.logical.command, &info)
        }
        .map_err(|result| {
            eprintln!("vk begin: {result:?}");
            Error::Submit
        })
    }

    pub(super) fn end(&self) -> Result<(), Error> {
        unsafe { self.logical.device.end_command_buffer(self.logical.command) }.map_err(|result| {
            eprintln!("vk end: {result:?}");
            Error::Submit
        })
    }

    pub(super) fn reset_command(&self) {
        unsafe {
            self.logical
                .device
                .reset_command_buffer(self.logical.command, vk::CommandBufferResetFlags::empty())
                .ok()
        };
    }
}

impl Session {
    fn finish(
        loaded: Loaded,
        headless: vk::SurfaceKHR,
        adapter: adapter::Adapter,
        logical: Logical,
    ) -> Result<Self, Error> {
        let sync = match Timeline::create(&logical.device) {
            Ok(sync) => sync,
            Err(err) => {
                return Self::abort(loaded, headless, logical, None, None, None, None, None, err);
            }
        };
        let swapchain = match Swapchain::create(&loaded, &logical, adapter.physical, headless) {
            Ok(swapchain) => swapchain,
            Err(err) => {
                return Self::abort(
                    loaded,
                    headless,
                    logical,
                    Some(sync),
                    None,
                    None,
                    None,
                    None,
                    err,
                );
            }
        };
        let target = match ColorTarget::create(&logical.device, &adapter.memory) {
            Ok(target) => target,
            Err(err) => {
                return Self::abort(
                    loaded,
                    headless,
                    logical,
                    Some(sync),
                    Some(swapchain),
                    None,
                    None,
                    None,
                    err,
                );
            }
        };
        let bytes = u64::from(target.extent.width) * u64::from(target.extent.height) * 4;
        let readback = match host_buffer(
            &logical,
            &adapter,
            bytes,
            vk::BufferUsageFlags::TRANSFER_DST,
        ) {
            Ok(buffer) => buffer,
            Err(err) => {
                return Self::abort(
                    loaded,
                    headless,
                    logical,
                    Some(sync),
                    Some(swapchain),
                    Some(target),
                    None,
                    None,
                    err,
                );
            }
        };
        let stamp = match host_buffer(
            &logical,
            &adapter,
            64 * 4,
            vk::BufferUsageFlags::STORAGE_BUFFER,
        ) {
            Ok(buffer) => buffer,
            Err(err) => {
                return Self::abort(
                    loaded,
                    headless,
                    logical,
                    Some(sync),
                    Some(swapchain),
                    Some(target),
                    Some(readback),
                    None,
                    err,
                );
            }
        };
        let shaders = match Shaders::create(&logical.device) {
            Ok(shaders) => shaders,
            Err(err) => {
                return Self::abort(
                    loaded,
                    headless,
                    logical,
                    Some(sync),
                    Some(swapchain),
                    Some(target),
                    Some(readback),
                    Some(stamp),
                    err,
                );
            }
        };
        let pipelines =
            match Pipelines::create(&logical.device, &shaders, stamp.buffer, COLOR_FORMAT) {
                Ok(pipelines) => pipelines,
                Err(err) => {
                    shaders.destroy(&logical.device);
                    return Self::abort(
                        loaded,
                        headless,
                        logical,
                        Some(sync),
                        Some(swapchain),
                        Some(target),
                        Some(readback),
                        Some(stamp),
                        err,
                    );
                }
            };
        Ok(Self {
            loaded,
            adapter,
            logical,
            sync,
            headless,
            swapchain,
            target,
            readback,
            stamp,
            shaders,
            pipelines,
            guests: Vec::new(),
            step: "ready",
            released: false,
        })
    }

    fn abort(
        loaded: Loaded,
        headless: vk::SurfaceKHR,
        logical: Logical,
        sync: Option<Timeline>,
        swapchain: Option<Swapchain>,
        target: Option<ColorTarget>,
        readback: Option<Buffer>,
        stamp: Option<Buffer>,
        err: Error,
    ) -> Result<Self, Error> {
        if let Some(buffer) = &stamp {
            buffer.destroy(&logical.device);
        }
        if let Some(buffer) = &readback {
            buffer.destroy(&logical.device);
        }
        if let Some(target) = &target {
            target.destroy(&logical.device);
        }
        if let Some(swapchain) = &swapchain {
            swapchain.destroy(&logical);
        }
        if let Some(sync) = &sync {
            sync.destroy(&logical.device);
        }
        logical.destroy();
        loaded.destroy_surface(headless);
        loaded.destroy();
        Err(err)
    }

    fn release(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        unsafe { self.logical.device.device_wait_idle().ok() };
        for guest in &self.guests {
            guest.destroy(&self.logical.device);
        }
        self.pipelines.destroy(&self.logical.device);
        self.shaders.destroy(&self.logical.device);
        self.stamp.destroy(&self.logical.device);
        self.readback.destroy(&self.logical.device);
        self.target.destroy(&self.logical.device);
        self.swapchain.destroy(&self.logical);
        self.sync.destroy(&self.logical.device);
        self.logical.destroy();
        self.loaded.destroy_surface(self.headless);
        self.loaded.destroy_in_place();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.release();
    }
}

fn host_buffer(
    logical: &Logical,
    adapter: &adapter::Adapter,
    size: u64,
    usage: vk::BufferUsageFlags,
) -> Result<Buffer, Error> {
    let flags = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
    Buffer::create(&logical.device, &adapter.memory, size, usage, flags)
}
