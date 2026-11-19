use crate::{
    Error,
    adapter::{Adapter, GpuCaps},
    presentation::{WindowConfig, WindowSurface},
};
use ash::{Entry, vk};
use std::{ffi::CStr, sync::Arc};

pub(crate) struct Context {
    pub vk: ash::Device,
    pub queue: vk::Queue,
    pub family: u32,
    pub heaps: vk::PhysicalDeviceMemoryProperties,
    pub name: String,
    pub caps: GpuCaps,
    pub physical: vk::PhysicalDevice,
    pub instance: ash::Instance,
    pub window: Option<WindowSurface>,
    _entry: Entry,
}
impl Context {
    pub fn open(config: Option<WindowConfig<'_>>) -> Result<Arc<Self>, Error> {
        let entry = unsafe { Entry::load() }.map_err(|e| Error::Loader(e.to_string()))?;
        let app = vk::ApplicationInfo::default()
            .application_name(c"Zelda NVN")
            .api_version(vk::API_VERSION_1_3);
        let mut extensions = Vec::new();
        if let Some(cfg) = &config {
            extensions.extend_from_slice(cfg.instance_extensions);
            extensions.extend([
                ash::khr::get_surface_capabilities2::NAME,
                ash::ext::surface_maintenance1::NAME,
            ]);
            extensions.sort_unstable();
            extensions.dedup();
        }
        let names: Vec<_> = extensions.into_iter().map(CStr::as_ptr).collect();
        let instance = unsafe {
            entry.create_instance(
                &vk::InstanceCreateInfo::default()
                    .application_info(&app)
                    .enabled_extension_names(&names),
                None,
            )
        }?;
        let choose = || {
            let window = config
                .map(|c| WindowSurface::new(&entry, &instance, c.create_surface))
                .transpose()?;
            Ok((Adapter::open(&instance, window.as_ref())?, window))
        };
        let (adapter, window) = match choose() {
            Ok(result) => result,
            Err(e) => {
                unsafe { instance.destroy_instance(None) };
                return Err(e);
            }
        };
        let Adapter {
            device,
            physical,
            family,
            caps,
            heaps,
            name,
        } = adapter;
        let queue = unsafe { device.get_device_queue(family, 0) };
        Ok(Arc::new(Self {
            vk: device,
            queue,
            family,
            heaps,
            name,
            caps,
            physical,
            instance,
            window,
            _entry: entry,
        }))
    }
}
impl Drop for Context {
    fn drop(&mut self) {
        unsafe {
            self.vk.destroy_device(None);
            drop(self.window.take());
            self.instance.destroy_instance(None)
        }
    }
}
