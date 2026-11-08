//! Device memory selection.

use ash::vk;

use crate::error::Error;

pub(super) fn allocate(
    device: &ash::Device,
    props: &vk::PhysicalDeviceMemoryProperties,
    requirements: vk::MemoryRequirements,
    flags: vk::MemoryPropertyFlags,
) -> Result<vk::DeviceMemory, Error> {
    let index = memory_type(props, requirements.memory_type_bits, flags).ok_or(Error::Memory)?;
    let info = vk::MemoryAllocateInfo::default()
        .allocation_size(requirements.size)
        .memory_type_index(index);
    unsafe { device.allocate_memory(&info, None) }.map_err(|result| {
        eprintln!("vk allocate: {result:?}");
        Error::Memory
    })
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
