//! Standalone ownership and attachment to an already enabled renderer device.
use super::{Gpu, Ownership, PushFn};
use crate::{
    Error, Facts,
    features::{EXTENSIONS, Requirements},
    missing,
};
use ash::vk;
use std::ffi::CStr;
use std::sync::Arc;

impl Gpu {
    pub(super) fn open() -> Result<Self, Error> {
        let entry = unsafe { ash::Entry::load() }
            .map_err(|_| Error::Vulkan("vkGetInstanceProcAddr", -1))?;
        let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
        let info = vk::InstanceCreateInfo::default().application_info(&app);
        let instance = unsafe { entry.create_instance(&info, None) }
            .map_err(|err| Error::Vulkan("vkCreateInstance", err.as_raw()))?;
        let result = (|| {
            let (physical, family, mut requirements) = choose(&instance)?;
            let mut core = vk::PhysicalDeviceFeatures::default();
            let mut f12 = vk::PhysicalDeviceVulkan12Features::default();
            let mut f13 = vk::PhysicalDeviceVulkan13Features::default();
            requirements.enable(&mut core, &mut f12, &mut f13)?;
            let mut features = vk::PhysicalDeviceFeatures2::default()
                .features(core)
                .push_next(&mut f12)
                .push_next(&mut f13)
                .push_next(&mut requirements.mixed)
                .push_next(&mut requirements.derivatives);
            let names = EXTENSIONS.map(|name| name.as_ptr());
            let priorities = [1.0];
            let queue = vk::DeviceQueueCreateInfo::default()
                .queue_family_index(family)
                .queue_priorities(&priorities);
            let info = vk::DeviceCreateInfo::default()
                .push_next(&mut features)
                .queue_create_infos(std::slice::from_ref(&queue))
                .enabled_extension_names(&names);
            let device = unsafe { instance.create_device(physical, &info, None) }
                .map_err(|err| Error::Vulkan("vkCreateDevice", err.as_raw()))?;
            let Some(push) = push_fn(&instance, device.handle()) else {
                unsafe { device.destroy_device(None) };
                return Err(Error::Requirement("vkCmdPushDescriptorSetKHR"));
            };
            Ok((device, physical, family, push))
        })();
        let (device, physical, family, push) = match result {
            Ok(value) => value,
            Err(err) => {
                unsafe { instance.destroy_instance(None) };
                return Err(err);
            }
        };
        let props = unsafe { instance.get_physical_device_properties(physical) };
        Ok(Self {
            ownership: Ownership::Owned { _entry: entry },
            instance,
            device,
            physical,
            family,
            push,
            name: device_name(&props),
            storage_align: props.limits.min_storage_buffer_offset_alignment.max(1),
            ubo_align: props
                .limits
                .min_uniform_buffer_offset_alignment
                .max(props.limits.min_storage_buffer_offset_alignment)
                .max(256),
        })
    }

    pub(super) unsafe fn borrow(
        instance: ash::Instance,
        device: ash::Device,
        physical: vk::PhysicalDevice,
        family: u32,
        enabled: Facts,
        owner: Arc<dyn Send + Sync>,
    ) -> Result<Self, Error> {
        if let Some(name) = missing(&enabled) {
            return Err(Error::Requirement(name));
        }
        let supported = unsafe { Requirements::query(&instance, physical) }?;
        if let Some(name) = missing(&supported.facts) {
            return Err(Error::Requirement(name));
        }
        let families = unsafe { instance.get_physical_device_queue_family_properties(physical) };
        if !families
            .get(family as usize)
            .is_some_and(|q| q.queue_count > 0 && q.queue_flags.contains(vk::QueueFlags::COMPUTE))
        {
            return Err(Error::Requirement("compute queue family"));
        }
        let push = push_fn(&instance, device.handle())
            .ok_or(Error::Requirement("vkCmdPushDescriptorSetKHR"))?;
        let props = unsafe { instance.get_physical_device_properties(physical) };
        Ok(Self {
            ownership: Ownership::Borrowed { _owner: owner },
            instance,
            device,
            physical,
            family,
            push,
            name: device_name(&props),
            storage_align: props.limits.min_storage_buffer_offset_alignment.max(1),
            ubo_align: props
                .limits
                .min_uniform_buffer_offset_alignment
                .max(props.limits.min_storage_buffer_offset_alignment)
                .max(256),
        })
    }
}

fn choose(instance: &ash::Instance) -> Result<(vk::PhysicalDevice, u32, Requirements), Error> {
    let devices = unsafe { instance.enumerate_physical_devices() }
        .map_err(|err| Error::Vulkan("vkEnumeratePhysicalDevices", err.as_raw()))?;
    let mut seen = Vec::new();
    for physical in devices {
        let props = unsafe { instance.get_physical_device_properties(physical) };
        if props.vendor_id != 0x1002 || props.device_type != vk::PhysicalDeviceType::DISCRETE_GPU {
            seen.push(device_name(&props));
            continue;
        }
        let families = unsafe { instance.get_physical_device_queue_family_properties(physical) };
        let family = families
            .iter()
            .position(|q| {
                q.queue_count > 0
                    && q.queue_flags
                        .contains(vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE)
            })
            .ok_or(Error::Requirement("graphics and compute queue"))? as u32;
        let requirements = unsafe { Requirements::query(instance, physical) }?;
        if let Some(name) = missing(&requirements.facts) {
            return Err(Error::Requirement(name));
        }
        return Ok((physical, family, requirements));
    }
    Err(Error::NoRadeon { seen })
}

fn push_fn(instance: &ash::Instance, device: vk::Device) -> Option<PushFn> {
    let pointer =
        unsafe { instance.get_device_proc_addr(device, c"vkCmdPushDescriptorSetKHR".as_ptr()) }?;
    Some(unsafe { std::mem::transmute::<unsafe extern "system" fn(), PushFn>(pointer) })
}

fn device_name(props: &vk::PhysicalDeviceProperties) -> String {
    unsafe { CStr::from_ptr(props.device_name.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}
