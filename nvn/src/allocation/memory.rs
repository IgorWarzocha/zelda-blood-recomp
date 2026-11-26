//! A resource owns one VMA lease. DMA-BUF imports stay direct Vulkan allocations.
use super::{audit, request::Request};
use crate::{Error, context::Context};
use ash::vk;
use std::{ptr::NonNull, sync::Arc};

pub(crate) struct Memory {
    pub(crate) bytes: u64,
    pub(crate) raw: vk::DeviceMemory,
    pub(super) host_cached: bool,
    pub(super) flags: vk::MemoryPropertyFlags,
    mapped: Option<usize>,
    witness: Arc<native_vk::BlockLive>,
    backing: Backing,
    _charge: Option<audit::Charge>,
}

enum Backing {
    // Held so Drop frees the VMA lease. Nothing else reads the handle.
    Vma(#[allow(dead_code)] native_vk::GpuAllocation),
    Imported {
        device: ash::Device,
        #[cfg(target_os = "linux")]
        _credit: Option<super::dma_buf::Credit>,
    },
}

impl Drop for Memory {
    fn drop(&mut self) {
        if let Backing::Imported { device, .. } = &self.backing {
            unsafe { device.free_memory(self.raw, None) };
        }
    }
}

impl Memory {
    pub(crate) fn witness(&self) -> &Arc<native_vk::BlockLive> {
        &self.witness
    }

    pub(crate) fn block_bytes(&self) -> u64 {
        self.witness.bytes
    }

    pub(crate) fn imported_readonly(&self) -> bool {
        matches!(self.backing, Backing::Imported { .. })
    }

    /// Mapping is not a byte-readiness proof. The pointer is the start of this
    /// lease. Callers keep producer completion and CPU visibility themselves.
    #[track_caller]
    pub(crate) fn mapped(&self) -> Result<NonNull<u8>, Error> {
        if !self.flags.contains(
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
        ) || self.bytes > isize::MAX as u64
        {
            return Err(Error::Invalid(
                "native allocation requires coherent host mapping",
            ));
        }
        self.mapped
            .and_then(|address| NonNull::new(address as *mut u8))
            .ok_or(Error::Invalid("coherent allocation has no mapping"))
    }

    fn from_gpu(
        ctx: &Context,
        gpu: native_vk::GpuAllocation,
        site: &'static std::panic::Location<'static>,
    ) -> Self {
        let heap = ctx.heaps.memory_types[gpu.memory_type as usize].heap_index;
        gpu.witness().pin_with(|| Box::new(ctx.renderer.clone()));
        Self {
            bytes: gpu.size,
            raw: gpu.memory,
            host_cached: gpu.flags.contains(vk::MemoryPropertyFlags::HOST_CACHED),
            flags: gpu.flags,
            mapped: gpu.mapped,
            witness: Arc::clone(gpu.witness()),
            _charge: audit::Charge::new(heap, site, gpu.size),
            backing: Backing::Vma(gpu),
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn imported(
        ctx: &Context,
        raw: vk::DeviceMemory,
        bytes: u64,
        index: u32,
        site: &'static std::panic::Location<'static>,
        credit: Option<super::dma_buf::Credit>,
    ) -> Self {
        let kind = ctx.heaps.memory_types[index as usize];
        let witness = Arc::new(native_vk::BlockLive::new(bytes));
        witness.pin_with(|| Box::new(ctx.renderer.clone()));
        Self {
            bytes,
            raw,
            host_cached: kind
                .property_flags
                .contains(vk::MemoryPropertyFlags::HOST_CACHED),
            flags: kind.property_flags,
            mapped: None,
            witness,
            _charge: audit::Charge::new(kind.heap_index, site, bytes),
            backing: Backing::Imported {
                device: ctx.vk.clone(),
                _credit: credit,
            },
        }
    }
}

pub(crate) fn allocate(
    ctx: &Arc<Context>,
    request: Request,
    required: vk::MemoryPropertyFlags,
    site: &'static std::panic::Location<'static>,
) -> Result<Memory, Error> {
    if required.contains(vk::MemoryPropertyFlags::DEVICE_LOCAL) {
        ctx.preflight_memory(request.requirements.size)?;
    }
    let map = required
        .contains(vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT);
    bind(
        ctx,
        request,
        native_vk::GpuRequest {
            required,
            preferred: vk::MemoryPropertyFlags::empty(),
            memory_type_bits: request.requirements.memory_type_bits,
            dedicated: request.dedicated,
            map,
        },
        site,
    )
}

pub(super) fn allocate_type(
    ctx: &Arc<Context>,
    request: Request,
    index: u32,
    site: &'static std::panic::Location<'static>,
) -> Result<Memory, Error> {
    let kind = ctx.heaps.memory_types[index as usize];
    if ctx.heaps.memory_heaps[kind.heap_index as usize]
        .flags
        .contains(vk::MemoryHeapFlags::DEVICE_LOCAL)
    {
        ctx.preflight_memory(request.requirements.size)?;
    }
    let map = kind
        .property_flags
        .contains(vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT);
    bind(
        ctx,
        request,
        native_vk::GpuRequest {
            required: vk::MemoryPropertyFlags::empty(),
            preferred: vk::MemoryPropertyFlags::empty(),
            memory_type_bits: 1 << index,
            dedicated: request.dedicated,
            map,
        },
        site,
    )
}

fn bind(
    ctx: &Context,
    request: Request,
    create: native_vk::GpuRequest,
    site: &'static std::panic::Location<'static>,
) -> Result<Memory, Error> {
    let gpu = match request.resource {
        super::request::Resource::Buffer(buffer) => {
            ctx.renderer.allocator().allocate_buffer(buffer, create)?
        }
        super::request::Resource::Image(image) => {
            ctx.renderer.allocator().allocate_image(image, create)?
        }
    };
    let bound = match request.resource {
        super::request::Resource::Buffer(buffer) => unsafe { gpu.bind_buffer(buffer) },
        super::request::Resource::Image(image) => unsafe { gpu.bind_image(image) },
    };
    bound?;
    Ok(Memory::from_gpu(ctx, gpu, site))
}

pub(super) fn memory_type(
    ctx: &Context,
    requirements: vk::MemoryRequirements,
    flags: vk::MemoryPropertyFlags,
) -> Option<u32> {
    (0..ctx.heaps.memory_type_count).find(|&index| {
        requirements.memory_type_bits & (1 << index) != 0
            && ctx.heaps.memory_types[index as usize]
                .property_flags
                .contains(flags)
    })
}

pub(super) fn system_buffer_type(
    ctx: &Context,
    requirements: vk::MemoryRequirements,
) -> Option<u32> {
    system_buffer_type_with(ctx, requirements, vk::MemoryPropertyFlags::empty())
}

pub(super) fn system_buffer_type_with(
    ctx: &Context,
    requirements: vk::MemoryRequirements,
    flags: vk::MemoryPropertyFlags,
) -> Option<u32> {
    (0..ctx.heaps.memory_type_count).find(|&index| {
        let kind = ctx.heaps.memory_types[index as usize];
        requirements.memory_type_bits & (1 << index) != 0
            && kind.property_flags.contains(
                vk::MemoryPropertyFlags::HOST_VISIBLE
                    | vk::MemoryPropertyFlags::HOST_COHERENT
                    | flags,
            )
            && !kind.property_flags.intersects(
                vk::MemoryPropertyFlags::PROTECTED | vk::MemoryPropertyFlags::DEVICE_COHERENT_AMD,
            )
            && !ctx.heaps.memory_heaps[kind.heap_index as usize]
                .flags
                .contains(vk::MemoryHeapFlags::DEVICE_LOCAL)
    })
}
