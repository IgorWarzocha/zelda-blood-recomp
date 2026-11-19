//! One graphics/compute queue. Resources outlive their handles through Arc ownership.
use super::Error;
use ash::{Entry, vk};
use std::{ffi::CStr, sync::Arc};

pub(crate) struct Context {
    pub vk: ash::Device,
    pub queue: vk::Queue,
    pub family: u32,
    pub heaps: vk::PhysicalDeviceMemoryProperties,
    pub name: String,
    pub physical: vk::PhysicalDevice,
    pub instance: ash::Instance,
    _entry: Entry,
}

impl Context {
    pub fn open() -> Result<Arc<Self>, Error> {
        let entry = unsafe { Entry::load() }.map_err(|e| Error::Loader(e.to_string()))?;
        let app = vk::ApplicationInfo::default()
            .application_name(c"Zelda NVN")
            .api_version(vk::API_VERSION_1_3);
        let instance = unsafe {
            entry.create_instance(
                &vk::InstanceCreateInfo::default().application_info(&app),
                None,
            )
        }?;
        let result = Self::select(&instance);
        let (device, queue, family, heaps, name, physical) = match result {
            Ok(v) => v,
            Err(e) => {
                unsafe { instance.destroy_instance(None) };
                return Err(e);
            }
        };
        Ok(Arc::new(Self {
            vk: device,
            queue,
            family,
            heaps,
            name,
            physical,
            instance,
            _entry: entry,
        }))
    }
    fn select(
        instance: &ash::Instance,
    ) -> Result<
        (
            ash::Device,
            vk::Queue,
            u32,
            vk::PhysicalDeviceMemoryProperties,
            String,
            vk::PhysicalDevice,
        ),
        Error,
    > {
        for physical in unsafe { instance.enumerate_physical_devices() }? {
            let p = unsafe { instance.get_physical_device_properties(physical) };
            if p.device_type != vk::PhysicalDeviceType::DISCRETE_GPU
                || p.vendor_id != 0x1002
                || p.api_version < vk::API_VERSION_1_3
            {
                continue;
            }
            let families =
                unsafe { instance.get_physical_device_queue_family_properties(physical) };
            let Some(index) = families.iter().position(|f| {
                f.queue_count > 0
                    && f.queue_flags
                        .contains(vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE)
            }) else {
                continue;
            };
            let family = index as u32;
            let mut timeline = vk::PhysicalDeviceTimelineSemaphoreFeatures::default();
            let mut sync = vk::PhysicalDeviceSynchronization2Features::default();
            let mut features = vk::PhysicalDeviceFeatures2::default()
                .push_next(&mut timeline)
                .push_next(&mut sync);
            unsafe { instance.get_physical_device_features2(physical, &mut features) };
            if timeline.timeline_semaphore == 0 || sync.synchronization2 == 0 {
                continue;
            }
            let priorities = [1.0];
            let queues = [vk::DeviceQueueCreateInfo::default()
                .queue_family_index(family)
                .queue_priorities(&priorities)];
            let mut timeline =
                vk::PhysicalDeviceTimelineSemaphoreFeatures::default().timeline_semaphore(true);
            let mut sync =
                vk::PhysicalDeviceSynchronization2Features::default().synchronization2(true);
            let info = vk::DeviceCreateInfo::default()
                .queue_create_infos(&queues)
                .push_next(&mut timeline)
                .push_next(&mut sync);
            let device = unsafe { instance.create_device(physical, &info, None) }?;
            let queue = unsafe { device.get_device_queue(family, 0) };
            let heaps = unsafe { instance.get_physical_device_memory_properties(physical) };
            let name = unsafe { CStr::from_ptr(p.device_name.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            return Ok((device, queue, family, heaps, name, physical));
        }
        Err(Error::NoDevice(
            "requires discrete AMD Vulkan 1.3 graphics+compute with synchronization2 and timeline semaphores",
        ))
    }
}
impl Drop for Context {
    fn drop(&mut self) {
        unsafe {
            self.vk.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}
