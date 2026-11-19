use crate::Error;
use ash::vk::{self, Handle};
use std::{
    ffi::CStr,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

pub struct WindowConfig<'a> {
    pub(crate) instance_extensions: &'a [&'a CStr],
    pub(crate) create_surface: fn(u64) -> u64,
}

impl<'a> WindowConfig<'a> {
    /// # Safety
    ///
    /// The factory must return zero or transfer ownership of a fresh VkSurfaceKHR
    /// created with the supplied instance and default allocation callbacks.
    /// The native window must remain alive until the device and presenter are dropped.
    pub unsafe fn new(instance_extensions: &'a [&'a CStr], create_surface: fn(u64) -> u64) -> Self {
        Self {
            instance_extensions,
            create_surface,
        }
    }
}

pub(crate) struct WindowSurface {
    pub(super) loader: ash::khr::surface::Instance,
    instance: u64,
    create: fn(u64) -> u64,
    handle: Mutex<vk::SurfaceKHR>,
    claimed: AtomicBool,
}

impl WindowSurface {
    pub(crate) fn new(
        entry: &ash::Entry,
        instance: &ash::Instance,
        factory: fn(u64) -> u64,
    ) -> Result<Self, Error> {
        let raw_instance = instance.handle().as_raw();
        let handle = vk::SurfaceKHR::from_raw(factory(raw_instance));
        if handle.is_null() {
            return Err(Error::Invalid(
                "native window did not create a Vulkan surface",
            ));
        }
        Ok(Self {
            loader: ash::khr::surface::Instance::new(entry, instance),
            instance: raw_instance,
            create: factory,
            handle: Mutex::new(handle),
            claimed: AtomicBool::new(false),
        })
    }

    pub(crate) fn supports(
        &self,
        physical: vk::PhysicalDevice,
        family: u32,
    ) -> Result<bool, Error> {
        let surface = self.handle()?;
        self.supports_surface(physical, family, surface)
    }

    fn supports_surface(
        &self,
        physical: vk::PhysicalDevice,
        family: u32,
        surface: vk::SurfaceKHR,
    ) -> Result<bool, Error> {
        Ok(unsafe {
            self.loader
                .get_physical_device_surface_support(physical, family, surface)?
        })
    }

    pub(super) fn handle(&self) -> Result<vk::SurfaceKHR, Error> {
        Ok(*self
            .handle
            .lock()
            .map_err(|_| Error::Invalid("presentation surface lock poisoned"))?)
    }

    pub(super) fn claim(&self) -> Result<(), Error> {
        if self.claimed.swap(true, Ordering::AcqRel) {
            return Err(Error::Invalid("native window already has a presenter"));
        }
        Ok(())
    }

    pub(super) fn release(&self) {
        self.claimed.store(false, Ordering::Release);
    }

    /// Called by the single presenter, after destroying all old swapchains.
    pub(super) fn renew(&self, physical: vk::PhysicalDevice, family: u32) -> Result<bool, Error> {
        let mut old = self
            .handle
            .lock()
            .map_err(|_| Error::Invalid("presentation surface lock poisoned"))?;
        if !old.is_null() {
            unsafe { self.loader.destroy_surface(*old, None) };
            *old = vk::SurfaceKHR::null();
        }
        let surface = vk::SurfaceKHR::from_raw((self.create)(self.instance));
        if surface.is_null() {
            return Ok(false);
        }
        match self.supports_surface(physical, family, surface) {
            Ok(true) => {
                *old = surface;
                Ok(true)
            }
            result => {
                unsafe { self.loader.destroy_surface(surface, None) };
                match result {
                    Ok(false) => Err(Error::Invalid(
                        "replacement surface needs a different queue family",
                    )),
                    Err(Error::Vulkan(vk::Result::ERROR_SURFACE_LOST_KHR)) => Ok(false),
                    Err(e) => Err(e),
                    Ok(true) => unreachable!(),
                }
            }
        }
    }
}

impl Drop for WindowSurface {
    fn drop(&mut self) {
        let handle = *self.handle.get_mut().unwrap_or_else(|e| e.into_inner());
        if !handle.is_null() {
            unsafe { self.loader.destroy_surface(handle, None) };
        }
    }
}
