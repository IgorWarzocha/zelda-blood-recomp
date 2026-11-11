//! Vulkan instance for a discrete RADV device.
//!
//! The loader stays alive until the instance handle has been destroyed.

use std::ffi::{CStr, CString};

use ash::vk;

use crate::error::Error;

pub(super) const API_VERSION: u32 = vk::make_api_version(0, 1, 4, 0);

pub(super) struct Loaded {
    entry: ash::Entry,
    instance: ash::Instance,
    pub(super) surface: ash::khr::surface::Instance,
    headless: ash::ext::headless_surface::Instance,
}

impl Loaded {
    pub(super) fn open() -> Result<Self, Error> {
        Self::open_extensions(&[])
    }

    pub(super) fn open_extensions(required: &[&str]) -> Result<Self, Error> {
        let entry = unsafe { ash::Entry::load() }.map_err(|_| Error::Device)?;
        let version = unsafe { entry.try_enumerate_instance_version() }
            .map_err(fail)?
            .unwrap_or(vk::API_VERSION_1_0);
        if version < API_VERSION {
            eprintln!("vk: Vulkan 1.4 loader required, found {version:#x}");
            return Err(Error::Unsupported);
        }
        let supported =
            unsafe { entry.enumerate_instance_extension_properties(None) }.map_err(fail)?;
        if !has(&supported, ash::khr::surface::NAME) {
            return Err(Error::Surface);
        }
        let mut names = vec![ash::khr::surface::NAME.as_ptr()];
        if has(&supported, ash::ext::headless_surface::NAME) {
            names.push(ash::ext::headless_surface::NAME.as_ptr());
        }
        if has(&supported, ash::khr::wayland_surface::NAME) {
            names.push(ash::khr::wayland_surface::NAME.as_ptr());
        }
        let required: Vec<_> = required
            .iter()
            .map(|name| CString::new(*name).map_err(|_| Error::Surface))
            .collect::<Result<_, _>>()?;
        for name in &required {
            if !has(&supported, name) {
                return Err(Error::Surface);
            }
            if !names
                .iter()
                .any(|&pointer| unsafe { CStr::from_ptr(pointer) } == name.as_c_str())
            {
                names.push(name.as_ptr());
            }
        }
        let app = vk::ApplicationInfo::default()
            .application_name(c"zelda-rust")
            .engine_name(c"zelda-rust")
            .api_version(API_VERSION);
        let info = vk::InstanceCreateInfo::default()
            .application_info(&app)
            .enabled_extension_names(&names);
        let instance = unsafe { entry.create_instance(&info, None) }.map_err(fail)?;
        let surface = ash::khr::surface::Instance::new(&entry, &instance);
        let headless = ash::ext::headless_surface::Instance::new(&entry, &instance);
        Ok(Self {
            entry,
            instance,
            surface,
            headless,
        })
    }

    pub(super) fn entry(&self) -> &ash::Entry {
        &self.entry
    }

    pub(super) fn instance(&self) -> &ash::Instance {
        &self.instance
    }

    pub(super) fn headless_surface(&self) -> Result<vk::SurfaceKHR, Error> {
        let info = vk::HeadlessSurfaceCreateInfoEXT::default();
        unsafe { self.headless.create_headless_surface(&info, None) }.map_err(|_| Error::Surface)
    }

    pub(super) fn destroy_surface(&self, surface: vk::SurfaceKHR) {
        unsafe { self.surface.destroy_surface(surface, None) };
    }

    pub(super) fn destroy(self) {
        unsafe { self.instance.destroy_instance(None) };
    }
}

fn has(extensions: &[vk::ExtensionProperties], name: &CStr) -> bool {
    extensions
        .iter()
        .any(|extension| extension_name(extension) == name)
}

fn extension_name(extension: &vk::ExtensionProperties) -> &CStr {
    unsafe { CStr::from_ptr(extension.extension_name.as_ptr()) }
}

fn fail(result: vk::Result) -> Error {
    eprintln!("vk instance: {result:?}");
    Error::Device
}
