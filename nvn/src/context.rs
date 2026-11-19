use crate::{
    Error,
    adapter::{Adapter, GpuCaps},
    presentation::{WindowConfig, WindowSurface},
};
use ash::{Entry, vk};
use std::{
    ffi::CStr,
    sync::{Arc, Mutex, MutexGuard},
};

pub(crate) struct Context {
    pub artifacts: std::sync::OnceLock<native_vk::graphics::DeviceArtifacts>,
    pub mesh: Option<ash::ext::mesh_shader::Device>,
    pub timestamps: Option<crate::timestamp::Support>,
    pub vk: ash::Device,
    pub queue: vk::Queue,
    pub family: u32,
    pub heaps: vk::PhysicalDeviceMemoryProperties,
    pub name: String,
    pub caps: GpuCaps,
    pub physical: vk::PhysicalDevice,
    pub instance: ash::Instance,
    pub window: Option<WindowSurface>,
    present: Option<PresentQueue>,
    shared_queue: Option<Mutex<()>>,
    _entry: Option<Entry>,
    pub renderer: Option<native_vk::graphics::RetainedDevice>,
}

struct PresentQueue {
    handle: vk::Queue,
    family: u32,
}

impl Context {
    pub fn on_renderer(renderer: &native_vk::GameRenderer) -> Arc<Self> {
        let lease = renderer.retained_device();
        let instance = lease.instance().clone();
        let vk = lease.device().clone();
        Arc::new(Self {
            artifacts: Default::default(),
            timestamps: crate::timestamp::Support::load(
                lease.entry(),
                &instance,
                lease.physical,
                &vk,
                &lease.caps,
            ),
            mesh: lease
                .caps
                .mesh_shader
                .then(|| ash::ext::mesh_shader::Device::new(&instance, &vk)),
            vk,
            instance,
            physical: lease.physical,
            name: lease.name.clone(),
            caps: lease.caps.clone(),
            queue: lease.queue(),
            family: lease.family(),
            heaps: lease.heaps,
            window: None,
            present: None,
            shared_queue: None,
            _entry: None,
            renderer: Some(lease),
        })
    }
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
            Ok((Adapter::open(&entry, &instance, window.as_ref())?, window))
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
            present,
            caps,
            heaps,
            name,
        } = adapter;
        let queue = unsafe { device.get_device_queue(family, 0) };
        let present = present.map(|(family, index)| PresentQueue {
            handle: unsafe { device.get_device_queue(family, index) },
            family,
        });
        let shared_queue = present.as_ref().is_some_and(|p| p.handle == queue);
        if let Some(present) = &present {
            if shared_queue {
                eprintln!(
                    "nvn: WSI shares graphics queue family {family}; serialize driver queue calls"
                );
            } else {
                eprintln!(
                    "nvn: independent WSI queue family {}; graphics family {family}",
                    present.family
                );
            }
        }
        Ok(Arc::new(Self {
            artifacts: Default::default(),
            timestamps: crate::timestamp::Support::load(
                &entry, &instance, physical, &device, &caps,
            ),
            mesh: caps
                .mesh_shader
                .then(|| ash::ext::mesh_shader::Device::new(&instance, &device)),
            vk: device,
            queue,
            family,
            heaps,
            name,
            caps,
            physical,
            instance,
            window,
            present,
            shared_queue: shared_queue.then(Mutex::default),
            _entry: Some(entry),
            renderer: None,
        }))
    }

    pub(crate) fn present_family(&self) -> u32 {
        self.present
            .as_ref()
            .expect("windowed context owns a present queue")
            .family
    }

    pub(crate) fn graphics_queue_lock(&self) -> Option<MutexGuard<'_, ()>> {
        if let Some(renderer) = &self.renderer {
            return Some(renderer.queue_lock());
        }
        self.shared_queue
            .as_ref()
            .map(|lock| lock.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub(crate) fn enqueue_window_present(
        &self,
        api: &ash::khr::swapchain::Device,
        info: &vk::PresentInfoKHR<'_>,
    ) -> Result<bool, vk::Result> {
        let present = self
            .present
            .as_ref()
            .expect("windowed context owns a present queue");
        let _queue = self.graphics_queue_lock();
        unsafe { api.queue_present(present.handle, info) }
    }
}
impl Drop for Context {
    fn drop(&mut self) {
        if self.renderer.is_some() {
            return;
        }
        unsafe {
            self.vk.destroy_device(None);
            drop(self.window.take());
            self.instance.destroy_instance(None)
        }
    }
}
