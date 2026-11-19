//! Device memory selection.

use ash::vk;

use crate::error::Error;

pub(super) fn allocate(
    device: &ash::Device,
    props: &vk::PhysicalDeviceMemoryProperties,
    requirements: vk::MemoryRequirements,
    flags: vk::MemoryPropertyFlags,
) -> Result<vk::DeviceMemory, Error> {
    allocate_preferred(
        device,
        props,
        requirements,
        flags,
        vk::MemoryPropertyFlags::empty(),
        "image",
        false,
    )
}

pub(super) fn allocate_preferred(
    device: &ash::Device,
    props: &vk::PhysicalDeviceMemoryProperties,
    requirements: vk::MemoryRequirements,
    flags: vk::MemoryPropertyFlags,
    preferred: vk::MemoryPropertyFlags,
    resource: &str,
    device_address: bool,
) -> Result<vk::DeviceMemory, Error> {
    allocate_bound(
        device,
        props,
        requirements,
        flags,
        preferred,
        resource,
        device_address,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn allocate_bound(
    device: &ash::Device,
    props: &vk::PhysicalDeviceMemoryProperties,
    requirements: vk::MemoryRequirements,
    flags: vk::MemoryPropertyFlags,
    preferred: vk::MemoryPropertyFlags,
    resource: &str,
    device_address: bool,
    dedicated_buffer: Option<vk::Buffer>,
) -> Result<vk::DeviceMemory, Error> {
    allocate_bound_raw(
        device,
        props,
        requirements,
        flags,
        preferred,
        resource,
        device_address,
        dedicated_buffer,
    )
    .map_err(|_| Error::Memory)
}

#[derive(Clone, Copy, Debug)]
pub(super) enum AllocationFailure {
    NoMemoryType,
    Vulkan(vk::Result),
}

#[allow(clippy::too_many_arguments)]
pub(super) fn allocate_bound_raw(
    device: &ash::Device,
    props: &vk::PhysicalDeviceMemoryProperties,
    requirements: vk::MemoryRequirements,
    flags: vk::MemoryPropertyFlags,
    preferred: vk::MemoryPropertyFlags,
    resource: &str,
    device_address: bool,
    dedicated_buffer: Option<vk::Buffer>,
) -> Result<vk::DeviceMemory, AllocationFailure> {
    // Fall back only during compatible-type selection, never after allocation fails.
    let index = memory_type(props, requirements.memory_type_bits, flags | preferred)
        .or_else(|| memory_type(props, requirements.memory_type_bits, flags))
        .ok_or(AllocationFailure::NoMemoryType)?;
    let mut address =
        vk::MemoryAllocateFlagsInfo::default().flags(vk::MemoryAllocateFlags::DEVICE_ADDRESS);
    let mut info = vk::MemoryAllocateInfo::default()
        .allocation_size(requirements.size)
        .memory_type_index(index);
    if device_address {
        info = info.push_next(&mut address);
    }
    let mut dedicated = vk::MemoryDedicatedAllocateInfo::default()
        .buffer(dedicated_buffer.unwrap_or(vk::Buffer::null()));
    if dedicated_buffer.is_some() {
        info = info.push_next(&mut dedicated);
    }
    let memory = unsafe { device.allocate_memory(&info, None) }.map_err(|result| {
        eprintln!("vk allocate: {result:?}");
        super::buffer::accounting::report("memory-allocation-error");
        AllocationFailure::Vulkan(result)
    })?;
    // Log actual selected properties, not an inference from aggregate VRAM use.
    // Once per type/class keeps the audit bounded even for transient uploads.
    if std::env::var_os("ZELDA_GPU_MEMORY_AUDIT").is_some_and(|value| value == "1") {
        use std::sync::atomic::{AtomicU32, Ordering};
        static DEVICE_BUFFER: AtomicU32 = AtomicU32::new(0);
        static DEVICE_IMAGE: AtomicU32 = AtomicU32::new(0);
        static UPLOAD: AtomicU32 = AtomicU32::new(0);
        static DOWNLOAD: AtomicU32 = AtomicU32::new(0);
        let (class, seen) = if flags.contains(vk::MemoryPropertyFlags::DEVICE_LOCAL) {
            (
                "device-local",
                if resource == "buffer" {
                    &DEVICE_BUFFER
                } else {
                    &DEVICE_IMAGE
                },
            )
        } else if preferred.contains(vk::MemoryPropertyFlags::HOST_CACHED) {
            ("download", &DOWNLOAD)
        } else {
            ("upload", &UPLOAD)
        };
        if seen.fetch_or(1u32 << index, Ordering::Relaxed) & (1u32 << index) == 0 {
            let kind = props.memory_types[index as usize];
            let heap = props.memory_heaps[kind.heap_index as usize];
            eprintln!(
                "vk allocation: resource={resource} class={class} type={index} heap={} flags={:?} heap_flags={:?} heap_size={:#x} allocation_size={:#x}",
                kind.heap_index, kind.property_flags, heap.flags, heap.size, requirements.size
            );
        }
    }
    if !preferred.is_empty() {
        let selected = props.memory_types[index as usize].property_flags;
        let fallback = !selected.contains(preferred);
        if fallback
            || preferred.contains(vk::MemoryPropertyFlags::HOST_CACHED)
            || std::env::var_os("ZELDA_GPU_MEMORY_AUDIT").is_some_and(|value| value == "1")
        {
            static READBACK_SELECTION: std::sync::Once = std::sync::Once::new();
            static READBACK_FALLBACK: std::sync::Once = std::sync::Once::new();
            let once = if fallback {
                &READBACK_FALLBACK
            } else {
                &READBACK_SELECTION
            };
            once.call_once(|| eprintln!(
                "vk readback memory: type={index} flags={selected:?} required={flags:?} preferred={preferred:?} fallback={fallback}"
            ));
        }
    }
    Ok(memory)
}

fn memory_type(
    props: &vk::PhysicalDeviceMemoryProperties,
    bits: u32,
    flags: vk::MemoryPropertyFlags,
) -> Option<u32> {
    (0..props.memory_type_count).find(|&index| {
        let kind = props.memory_types[index as usize];
        bits & (1 << index) != 0 && kind.property_flags.contains(flags)
    })
}
