//! Discrete RADV selection.
//!
//! Integrated graphics and every other driver are ignored. RADV older than
//! Mesa 26.1.4 is ignored too: it launches a draw's task shaders before the
//! cache flushes queued ahead of them, and the compute ring stalls until the
//! kernel resets the GPU. `ZELDA_ALLOW_OLD_RADV=1` keeps that device. The
//! largest device-local heap wins when more than one discrete RADV device is
//! present.

use std::ffi::CStr;

use ash::vk;

use super::instance::Loaded;
use crate::error::Error;

#[derive(Clone)]
pub(super) struct Adapter {
    pub(super) physical: vk::PhysicalDevice,
    pub(super) name: String,
    pub(super) family: u32,
    pub(super) sparse_queue: bool,
    pub(super) memory: vk::PhysicalDeviceMemoryProperties,
    pub(super) limits: vk::PhysicalDeviceLimits,
    pub(super) api_version: u32,
    pub(super) view_2d: bool,
}

pub(super) fn select(loaded: &Loaded, surface: vk::SurfaceKHR) -> Result<Adapter, Error> {
    let devices = unsafe { loaded.instance().enumerate_physical_devices() }.map_err(device_err)?;
    let mut best: Option<Adapter> = None;
    let mut best_heap = 0u64;
    for physical in devices {
        let Some(adapter) = consider(loaded, physical, surface) else {
            continue;
        };
        let heap = device_local_bytes(&adapter.memory);
        if best.is_none() || heap > best_heap {
            best_heap = heap;
            best = Some(adapter);
        }
    }
    best.ok_or(Error::Device)
}

fn consider(
    loaded: &Loaded,
    physical: vk::PhysicalDevice,
    surface: vk::SurfaceKHR,
) -> Option<Adapter> {
    let mut driver = vk::PhysicalDeviceDriverProperties::default();
    let (device_type, name, api_version, limits) = {
        let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut driver);
        unsafe {
            loaded
                .instance()
                .get_physical_device_properties2(physical, &mut properties)
        };
        (
            properties.properties.device_type,
            device_name(&properties.properties),
            properties.properties.api_version,
            properties.properties.limits,
        )
    };
    if device_type != vk::PhysicalDeviceType::DISCRETE_GPU
        || driver.driver_id != vk::DriverId::MESA_RADV
    {
        return None;
    }
    // Mesa 26.1.4 is "radv: fix a synchronization issue with taskmesh and
    // pending cache flushes". Earlier RADV releases the draw's task shaders
    // first, and the game's task draws stall the compute ring.
    let driver_info = driver
        .driver_info_as_c_str()
        .ok()
        .and_then(|info| info.to_str().ok())
        .unwrap_or("");
    if radv_before_task_flush(driver_info) {
        if std::env::var_os("ZELDA_ALLOW_OLD_RADV").is_some_and(|value| value == "1") {
            eprintln!(
                "vk: {name}: {driver_info} is older than Mesa 26.1.4; ZELDA_ALLOW_OLD_RADV=1 keeps this device, and task shader draws can hang the GPU"
            );
        } else {
            eprintln!(
                "vk: skipping {name}: {driver_info} is older than Mesa 26.1.4; task shader draws hang the GPU until the kernel resets it"
            );
            return None;
        }
    }
    if api_version < super::instance::API_VERSION {
        eprintln!("vk: skipping {name}: Vulkan 1.4 required, found {api_version:#x}");
        return None;
    }
    eprintln!(
        "vk: {name} Vulkan {}.{}.{}; application baseline 1.4",
        vk::api_version_major(api_version),
        vk::api_version_minor(api_version),
        vk::api_version_patch(api_version)
    );
    let (family, queue_flags) = present_family(loaded, physical, surface)?;
    let extensions = unsafe {
        loaded
            .instance()
            .enumerate_device_extension_properties(physical)
    }
    .ok()?;
    if !has_extension(&extensions, ash::khr::swapchain::NAME) {
        return None;
    }
    let view_2d = supports_view_2d(loaded, physical, &extensions);
    let memory = unsafe {
        loaded
            .instance()
            .get_physical_device_memory_properties(physical)
    };
    Some(Adapter {
        physical,
        name,
        family,
        sparse_queue: queue_flags.contains(vk::QueueFlags::SPARSE_BINDING),
        memory,
        limits,
        api_version,
        view_2d,
    })
}

fn present_family(
    loaded: &Loaded,
    physical: vk::PhysicalDevice,
    surface: vk::SurfaceKHR,
) -> Option<(u32, vk::QueueFlags)> {
    let families = unsafe {
        loaded
            .instance()
            .get_physical_device_queue_family_properties(physical)
    };
    families.iter().enumerate().find_map(|(index, family)| {
        let graphics = family
            .queue_flags
            .contains(vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE);
        let present = surface == vk::SurfaceKHR::null()
            || unsafe {
                loaded
                    .surface
                    .get_physical_device_surface_support(physical, index as u32, surface)
            }
            .unwrap_or(false);
        (graphics && present).then_some((index as u32, family.queue_flags))
    })
}

fn supports_view_2d(
    loaded: &Loaded,
    physical: vk::PhysicalDevice,
    extensions: &[vk::ExtensionProperties],
) -> bool {
    if !has_extension(extensions, ash::ext::image_2d_view_of_3d::NAME) {
        return false;
    }
    let mut view = vk::PhysicalDeviceImage2DViewOf3DFeaturesEXT::default();
    let mut features = vk::PhysicalDeviceFeatures2::default().push_next(&mut view);
    unsafe {
        loaded
            .instance()
            .get_physical_device_features2(physical, &mut features)
    };
    view.image2_d_view_of3_d != 0 && view.sampler2_d_view_of3_d != 0
}

fn has_extension(extensions: &[vk::ExtensionProperties], name: &CStr) -> bool {
    extensions
        .iter()
        .any(|extension| unsafe { CStr::from_ptr(extension.extension_name.as_ptr()) } == name)
}

fn device_name(properties: &vk::PhysicalDeviceProperties) -> String {
    properties
        .device_name_as_c_str()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|_| String::from("radv"))
}

fn device_local_bytes(memory: &vk::PhysicalDeviceMemoryProperties) -> u64 {
    (0..memory.memory_heap_count)
        .filter_map(|index| {
            let heap = memory.memory_heaps[index as usize];
            heap.flags
                .contains(vk::MemoryHeapFlags::DEVICE_LOCAL)
                .then_some(heap.size)
        })
        .max()
        .unwrap_or(0)
}

fn device_err(result: vk::Result) -> Error {
    eprintln!("vk device list: {result:?}");
    Error::Device
}

/// Mesa `driverInfo` older than 26.1.4, the first RADV that orders task
/// shaders after pending cache flushes. A version that cannot be read is kept.
fn radv_before_task_flush(driver_info: &str) -> bool {
    let version: Vec<u32> = driver_info
        .trim_start_matches("Mesa ")
        .split(|character: char| !character.is_ascii_digit())
        .take(3)
        .map_while(|part| part.parse().ok())
        .collect();
    match version[..] {
        [major, minor, patch] => (major, minor, patch) < (26, 1, 4),
        _ => false,
    }
}
