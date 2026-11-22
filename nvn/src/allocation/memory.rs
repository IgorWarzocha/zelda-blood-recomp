//! Memory-type selection and allocation, shared by buffers and images.
use super::{Memory, audit};
use crate::{Error, context::Context};
use ash::vk;

pub(crate) fn allocate(
    ctx: &Context,
    r: vk::MemoryRequirements,
    required: vk::MemoryPropertyFlags,
    bda: bool,
    site: &'static std::panic::Location<'static>,
) -> Result<Memory, Error> {
    let index =
        memory_type(ctx, r, required).ok_or(Error::NoDevice("no suitable Vulkan memory type"))?;
    allocate_type(ctx, r.size, index, bda, site)
}

pub(super) fn memory_type(
    ctx: &Context,
    r: vk::MemoryRequirements,
    flags: vk::MemoryPropertyFlags,
) -> Option<u32> {
    (0..ctx.heaps.memory_type_count).find(|&i| {
        r.memory_type_bits & (1 << i) != 0
            && ctx.heaps.memory_types[i as usize]
                .property_flags
                .contains(flags)
    })
}

pub(super) fn system_buffer_type(ctx: &Context, r: vk::MemoryRequirements) -> Option<u32> {
    (0..ctx.heaps.memory_type_count).find(|&i| {
        let t = ctx.heaps.memory_types[i as usize];
        r.memory_type_bits & (1 << i) != 0
            && t.property_flags.contains(
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            )
            && !t.property_flags.intersects(
                vk::MemoryPropertyFlags::PROTECTED | vk::MemoryPropertyFlags::DEVICE_COHERENT_AMD,
            )
            && !ctx.heaps.memory_heaps[t.heap_index as usize]
                .flags
                .contains(vk::MemoryHeapFlags::DEVICE_LOCAL)
    })
}

pub(super) fn allocate_type(
    ctx: &Context,
    size: u64,
    index: u32,
    bda: bool,
    site: &'static std::panic::Location<'static>,
) -> Result<Memory, Error> {
    let heap = ctx.heaps.memory_types[index as usize].heap_index;
    if ctx.heaps.memory_heaps[heap as usize]
        .flags
        .contains(vk::MemoryHeapFlags::DEVICE_LOCAL)
    {
        ctx.preflight_memory(size)?;
    }
    let mut flags =
        vk::MemoryAllocateFlagsInfo::default().flags(vk::MemoryAllocateFlags::DEVICE_ADDRESS);
    let mut alloc = vk::MemoryAllocateInfo::default()
        .allocation_size(size)
        .memory_type_index(index);
    if bda {
        alloc = alloc.push_next(&mut flags)
    }
    let probe = platform::frame_trace::event_enabled("nvn_allocate_memory").then(|| {
        let cpu = platform::frame_trace::thread_cpu_ns();
        (cpu, platform::frame_trace::now_ns())
    });
    let result = unsafe { ctx.vk.allocate_memory(&alloc, None) };
    if let Some((cpu_start, begin)) = probe {
        let end = platform::frame_trace::now_ns();
        let cpu = cpu_start
            .zip(platform::frame_trace::thread_cpu_ns())
            .and_then(|(a, b)| b.checked_sub(a));
        let result_code = result.as_ref().err().map_or(0, |e| e.as_raw());
        platform::frame_trace::event(
            "nvn_allocate_memory",
            format_args!(
                "site={site} heap={heap} memory_type={index} bytes={size} begin_ns={begin} end_ns={end} cpu_ns={} success={} result_code={result_code}",
                cpu.map_or(-1, i128::from),
                result.is_ok(),
            ),
        );
    }
    let raw = result?;
    Ok(Memory {
        bytes: size,
        raw,
        host_cached: ctx.heaps.memory_types[index as usize]
            .property_flags
            .contains(vk::MemoryPropertyFlags::HOST_CACHED),
        _charge: audit::Charge::new(heap, site, size),
    })
}
