//! Vulkan instance, adapter selection, and logical-device feature chains.

use std::ffi::CStr;
use std::mem::ManuallyDrop;

use ash::vk;

use super::{Gpu, PushFn};
use crate::error::Error;
use crate::facts::{self, Facts};

const AMD: u32 = 0x1002;
const MIXED_STYPE: i32 = 1_000_673_000;
const DERIV_STYPE: i32 = 1_000_201_000;

impl Gpu {
    pub(super) fn open() -> Result<Self, Error> {
        let entry = unsafe { ash::Entry::load() }
            .map_err(|_| Error::Vulkan("vkGetInstanceProcAddr", -1))?;
        let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
        let info = vk::InstanceCreateInfo::default().application_info(&app);
        let instance = unsafe { entry.create_instance(&info, None) }
            .map_err(|err| Error::Vulkan("vkCreateInstance", err.as_raw()))?;
        let chosen = match choose(&instance) {
            Ok(chosen) => chosen,
            Err(err) => {
                unsafe { instance.destroy_instance(None) };
                return Err(err);
            }
        };
        let device = match create_device(&instance, chosen.physical, chosen.family, &chosen.facts) {
            Ok(device) => device,
            Err(err) => {
                unsafe { instance.destroy_instance(None) };
                return Err(err);
            }
        };
        let push = push_fn(&instance, device.handle())
            .ok_or(Error::Requirement("VK_KHR_push_descriptor"))?;
        let props = unsafe { instance.get_physical_device_properties(chosen.physical) };
        let align = props.limits.min_uniform_buffer_offset_alignment.max(256);
        Ok(Self {
            entry: ManuallyDrop::new(entry),
            instance: ManuallyDrop::new(instance),
            device: ManuallyDrop::new(device),
            physical: chosen.physical,
            family: chosen.family,
            push,
            name: chosen.name,
            ubo_align: align,
        })
    }
}

struct Chosen {
    physical: vk::PhysicalDevice,
    family: u32,
    name: String,
    facts: Facts,
}

fn choose(instance: &ash::Instance) -> Result<Chosen, Error> {
    let devices = unsafe { instance.enumerate_physical_devices() }
        .map_err(|err| Error::Vulkan("vkEnumeratePhysicalDevices", err.as_raw()))?;
    let mut seen = Vec::new();
    for physical in devices {
        let props = unsafe { instance.get_physical_device_properties(physical) };
        let name = device_name(&props);
        let kind = format!("{name} ({:?})", props.device_type);
        if props.vendor_id != AMD || props.device_type != vk::PhysicalDeviceType::DISCRETE_GPU {
            seen.push(kind);
            continue;
        }
        let family = queue_family(instance, physical)
            .ok_or(Error::Requirement("graphics and compute queue"))?;
        let facts = query_facts(instance, physical)?;
        if let Some(missing) = facts::missing(&facts) {
            return Err(Error::Requirement(missing));
        }
        return Ok(Chosen {
            physical,
            family,
            name,
            facts,
        });
    }
    if seen.is_empty() {
        seen.push("no Vulkan device".into());
    }
    Err(Error::NoRadeon { seen })
}

fn queue_family(instance: &ash::Instance, physical: vk::PhysicalDevice) -> Option<u32> {
    let families = unsafe { instance.get_physical_device_queue_family_properties(physical) };
    families.iter().enumerate().find_map(|(index, family)| {
        let flags = family.queue_flags;
        (flags.contains(vk::QueueFlags::GRAPHICS) && flags.contains(vk::QueueFlags::COMPUTE))
            .then_some(index as u32)
    })
}

fn query_facts(instance: &ash::Instance, physical: vk::PhysicalDevice) -> Result<Facts, Error> {
    let extensions = unsafe { instance.enumerate_device_extension_properties(physical) }
        .map_err(|err| Error::Vulkan("vkEnumerateDeviceExtensionProperties", err.as_raw()))?;
    let names: Vec<String> = extensions.iter().map(extension_name).collect();
    let mut mixed = MixedFeatures {
        s_type: vk::StructureType::from_raw(MIXED_STYPE),
        p_next: std::ptr::null_mut(),
        float16_acc_f32: 0,
        float16_acc_f16: 0,
        bf16: 0,
        f8: 0,
    };
    let mut deriv = DerivFeatures {
        s_type: vk::StructureType::from_raw(DERIV_STYPE),
        p_next: &mut mixed as *mut MixedFeatures as *mut std::ffi::c_void,
        quads: 0,
        linear: 0,
    };
    let mut f13 = vk::PhysicalDeviceVulkan13Features::default();
    f13.p_next = &mut deriv as *mut DerivFeatures as *mut std::ffi::c_void;
    let mut f12 = vk::PhysicalDeviceVulkan12Features::default();
    f12.p_next = &mut f13 as *mut vk::PhysicalDeviceVulkan13Features as *mut std::ffi::c_void;
    let mut features = vk::PhysicalDeviceFeatures2::default();
    features.p_next = &mut f12 as *mut vk::PhysicalDeviceVulkan12Features as *mut std::ffi::c_void;
    unsafe { instance.get_physical_device_features2(physical, &mut features) };
    let mut floats = vk::PhysicalDeviceFloatControlsProperties::default();
    let mut subgroup = vk::PhysicalDeviceSubgroupProperties::default();
    subgroup.p_next =
        &mut floats as *mut vk::PhysicalDeviceFloatControlsProperties as *mut std::ffi::c_void;
    let mut properties = vk::PhysicalDeviceProperties2::default();
    properties.p_next =
        &mut subgroup as *mut vk::PhysicalDeviceSubgroupProperties as *mut std::ffi::c_void;
    unsafe { instance.get_physical_device_properties2(physical, &mut properties) };
    Ok(Facts {
        shader_float16: f12.shader_float16 != 0,
        shader_int8: f12.shader_int8 != 0,
        shader_int16: features.features.shader_int16 != 0,
        shader_integer_dot_product: f13.shader_integer_dot_product != 0,
        mixed_float16_acc_f32: mixed.float16_acc_f32 != 0,
        compute_derivative_group_linear: deriv.linear != 0,
        subgroup_compute: subgroup
            .supported_stages
            .contains(vk::ShaderStageFlags::COMPUTE),
        subgroup_quad: subgroup
            .supported_operations
            .contains(vk::SubgroupFeatureFlags::QUAD),
        denorm_preserve_f16: floats.shader_denorm_preserve_float16 != 0,
        storage_write_without_format: features.features.shader_storage_image_write_without_format
            != 0,
        synchronization2: f13.synchronization2 != 0,
        push_descriptor: names.iter().any(|name| name == "VK_KHR_push_descriptor"),
        mixed_extension: names
            .iter()
            .any(|name| name == "VK_VALVE_shader_mixed_float_dot_product"),
        derivatives_extension: names
            .iter()
            .any(|name| name == "VK_KHR_compute_shader_derivatives"),
    })
}

fn create_device(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
    family: u32,
    facts: &Facts,
) -> Result<ash::Device, Error> {
    let _ = facts;
    let mut mixed = MixedFeatures {
        s_type: vk::StructureType::from_raw(MIXED_STYPE),
        p_next: std::ptr::null_mut(),
        float16_acc_f32: 1,
        float16_acc_f16: 0,
        bf16: 0,
        f8: 0,
    };
    let mut deriv = DerivFeatures {
        s_type: vk::StructureType::from_raw(DERIV_STYPE),
        p_next: &mut mixed as *mut MixedFeatures as *mut std::ffi::c_void,
        quads: 0,
        linear: 1,
    };
    let mut f13 = vk::PhysicalDeviceVulkan13Features::default();
    f13.p_next = &mut deriv as *mut DerivFeatures as *mut std::ffi::c_void;
    f13.synchronization2 = 1;
    f13.shader_integer_dot_product = 1;
    let mut f12 = vk::PhysicalDeviceVulkan12Features::default();
    f12.p_next = &mut f13 as *mut vk::PhysicalDeviceVulkan13Features as *mut std::ffi::c_void;
    f12.shader_float16 = 1;
    f12.shader_int8 = 1;
    let mut core = vk::PhysicalDeviceFeatures::default();
    core.shader_int16 = 1;
    core.shader_storage_image_write_without_format = 1;
    let mut features = vk::PhysicalDeviceFeatures2::default();
    features.p_next = &mut f12 as *mut vk::PhysicalDeviceVulkan12Features as *mut std::ffi::c_void;
    features.features = core;
    let names = [
        c"VK_KHR_push_descriptor".as_ptr(),
        c"VK_KHR_compute_shader_derivatives".as_ptr(),
        c"VK_VALVE_shader_mixed_float_dot_product".as_ptr(),
    ];
    let priority = 1.0f32;
    let queue = vk::DeviceQueueCreateInfo::default()
        .queue_family_index(family)
        .queue_priorities(std::slice::from_ref(&priority));
    let info = vk::DeviceCreateInfo::default()
        .push_next(&mut features)
        .queue_create_infos(std::slice::from_ref(&queue))
        .enabled_extension_names(&names);
    unsafe { instance.create_device(physical, &info, None) }
        .map_err(|err| Error::Vulkan("vkCreateDevice", err.as_raw()))
}

fn push_fn(instance: &ash::Instance, device: vk::Device) -> Option<PushFn> {
    let pointer =
        unsafe { instance.get_device_proc_addr(device, c"vkCmdPushDescriptorSetKHR".as_ptr()) }?;
    // The loaded proc is vkCmdPushDescriptorSetKHR. PushFn matches that call.
    Some(unsafe { std::mem::transmute::<_, PushFn>(pointer) })
}

#[repr(C)]
struct MixedFeatures {
    s_type: vk::StructureType,
    p_next: *mut std::ffi::c_void,
    float16_acc_f32: u32,
    float16_acc_f16: u32,
    bf16: u32,
    f8: u32,
}

#[repr(C)]
struct DerivFeatures {
    s_type: vk::StructureType,
    p_next: *mut std::ffi::c_void,
    quads: u32,
    linear: u32,
}

fn device_name(props: &vk::PhysicalDeviceProperties) -> String {
    let bytes = &props.device_name;
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(bytes.as_ptr().cast(), end) })
        .into_owned()
}

fn extension_name(ext: &vk::ExtensionProperties) -> String {
    unsafe { CStr::from_ptr(ext.extension_name.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}
