//! Vulkan instance for a discrete RADV device.
//!
//! The loader stays alive until the instance handle has been destroyed.

use std::ffi::{CStr, CString};

use ash::vk;

use crate::error::Error;

pub(super) const API_VERSION: u32 = vk::make_api_version(0, 1, 4, 0);
pub(super) const EXECUTION_STAGES: &str = "ZELDA_RGP_EXECUTION_STAGES";

/// RADV's on-disk shader cache defaults to about 1 GB and evicts past that,
/// so a full cache drops compiled stages and the game builds them again.
/// 10 GiB is a cap, not reserved space.
///
/// A value already in the environment is left unchanged.
///
/// # Safety
///
/// The first call must happen before any other thread in this process can
/// read or write the environment. `set_var` is not synchronized with other
/// threads. `Once` only serializes calls to this function; it does not make
/// a later first call safe.
pub unsafe fn reserve_shader_disk_cache() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        match std::env::var_os("MESA_SHADER_CACHE_MAX_SIZE") {
            Some(value) => {
                eprintln!("vk: MESA_SHADER_CACHE_MAX_SIZE={}", value.to_string_lossy());
            }
            None => {
                // SAFETY: the caller promised no other thread can observe the
                // environment yet. Nothing else writes this name.
                unsafe { std::env::set_var("MESA_SHADER_CACHE_MAX_SIZE", "10G") };
                eprintln!(
                    "vk: MESA_SHADER_CACHE_MAX_SIZE=10G (unset; RADV evicts its shader disk cache past about 1 GB)"
                );
            }
        }
        // Stock RADV 26.3+ requires this opt-in to advertise VK_NV_cooperative_matrix2
        // for RDNA4 FP8 FSR 4.1.2. Enable by default unless explicitly overridden.
        if std::env::var_os("radv_cooperative_matrix2_nv").is_none() {
            // SAFETY: single-threaded process startup before Vulkan ICD load.
            unsafe { std::env::set_var("radv_cooperative_matrix2_nv", "true") };
            eprintln!("vk: radv_cooperative_matrix2_nv=true (default for RDNA4 FP8 FSR)");
        }
    });
}

pub(super) struct Loaded {
    entry: ash::Entry,
    instance: ash::Instance,
    pub(super) surface: ash::khr::surface::Instance,
    pub(super) execution_labels: bool,
}

impl Loaded {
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
        let execution_labels = std::env::var_os(EXECUTION_STAGES).is_some();
        if execution_labels {
            if [
                "ZELDA_RGP_PIPELINE_MAP",
                "ZELDA_NATIVE_PIPELINE_CAPTURE",
                "ZELDA_NATIVE_PIPELINE_CAPTURE_IDS",
                "ZELDA_NATIVE_PIPELINE_CAPTURE_RECIPES",
            ]
            .into_iter()
            .any(|name| std::env::var_os(name).is_some())
            {
                eprintln!("vk: execution attribution cannot use pipeline creation capture");
                return Err(Error::Unsupported);
            }
            if !has(&supported, ash::ext::debug_utils::NAME) {
                eprintln!("vk: selected execution attribution requires VK_EXT_debug_utils");
                return Err(Error::Unsupported);
            }
            names.push(ash::ext::debug_utils::NAME.as_ptr());
        }
        if has(&supported, ash::khr::wayland_surface::NAME) {
            names.push(ash::khr::wayland_surface::NAME.as_ptr());
        }
        // Gamescope can add swapchain maintenance at device creation. Its
        // surface-maintenance instance dependency must already be enabled.
        let maintenance = [
            ash::khr::get_surface_capabilities2::NAME,
            ash::ext::surface_maintenance1::NAME,
        ];
        if maintenance.iter().all(|name| has(&supported, name)) {
            names.extend(maintenance.map(|name| name.as_ptr()));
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
        Ok(Self {
            entry,
            instance,
            surface,
            execution_labels,
        })
    }

    pub(super) fn entry(&self) -> &ash::Entry {
        &self.entry
    }

    pub(super) fn instance(&self) -> &ash::Instance {
        &self.instance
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
