//! A resource owns one VMA lease. DMA-BUF imports stay direct Vulkan allocations.
use crate::{Error, context::Context};
use ash::vk;
use std::{ptr::NonNull, sync::Arc};

pub(crate) struct Memory {
    pub(crate) bytes: u64,
    pub(super) host_cached: bool,
    pub(super) flags: vk::MemoryPropertyFlags,
    mapped: Option<usize>,
    backing: Backing,
    // Keep device dispatch alive through the backing's final release.
    _device: Arc<dyn Send + Sync>,
}

enum Backing {
    Vma {
        _lease: native_vk::GpuAllocation,
    },
    Imported {
        device: ash::Device,
        raw: vk::DeviceMemory,
        #[cfg(target_os = "linux")]
        _credit: Option<super::dma_buf::Credit>,
    },
    /// Direct-coherent `VK_EXT_external_memory_dma_buf` pool backing for a single-chunk pool.
    /// `_chunk` drops BEFORE `_pool_pin` so `vkFreeMemory` runs before unpinning.
    HostImported {
        _chunk: Arc<super::host_import::HostImportChunk>,
        _pool_pin: Arc<dyn std::any::Any + Send + Sync>,
    },
    /// Sparse demand-chunked `VK_EXT_external_memory_dma_buf` pool backing (`VK_BUFFER_CREATE_SPARSE_BINDING_BIT`).
    /// `sparse` owns the `vk::Buffer`, bound chunks, `memfd` pin, and `Shared` owner in strict drop order.
    HostImportedSparse {
        sparse: Arc<super::host_import::SparseHostPool>,
    },
}

impl Drop for Memory {
    fn drop(&mut self) {
        match &self.backing {
            Backing::Imported { device, raw, .. } => {
                unsafe { device.free_memory(*raw, None) };
            }
            Backing::HostImportedSparse { sparse } => {
                sparse.mark_retired();
            }
            Backing::Vma { .. } | Backing::HostImported { .. } => {}
        }
    }
}

impl Memory {
    pub(crate) fn is_host_imported(&self) -> bool {
        matches!(
            self.backing,
            Backing::HostImported { .. } | Backing::HostImportedSparse { .. }
        )
    }

    pub(crate) fn owns_buffer_handle(&self) -> bool {
        matches!(self.backing, Backing::HostImportedSparse { .. })
    }

    pub(crate) fn sparse_host_pool(&self) -> Option<&Arc<super::host_import::SparseHostPool>> {
        match &self.backing {
            Backing::HostImportedSparse { sparse } => Some(sparse),
            _ => None,
        }
    }

    pub(crate) fn imported_readonly(&self) -> bool {
        matches!(self.backing, Backing::Imported { .. })
    }

    pub(crate) fn imported_memory(&self) -> Option<vk::DeviceMemory> {
        match self.backing {
            Backing::Imported { raw, .. } => Some(raw),
            Backing::Vma { .. }
            | Backing::HostImported { .. }
            | Backing::HostImportedSparse { .. } => None,
        }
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

    pub(crate) fn from_gpu(
        ctx: &Context,
        mut gpu: native_vk::GpuAllocation,
        site: &'static std::panic::Location<'static>,
    ) -> Self {
        gpu.retag_audit(site);
        Self {
            bytes: gpu.size,
            host_cached: gpu.flags.contains(vk::MemoryPropertyFlags::HOST_CACHED),
            flags: gpu.flags,
            mapped: gpu.mapped,
            backing: Backing::Vma { _lease: gpu },
            _device: ctx.renderer.allocation_owner(),
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn imported(
        ctx: &Context,
        raw: vk::DeviceMemory,
        bytes: u64,
        index: u32,
        _site: &'static std::panic::Location<'static>,
        credit: Option<super::dma_buf::Credit>,
    ) -> Self {
        let kind = ctx.heaps.memory_types[index as usize];
        Self {
            bytes,
            host_cached: kind
                .property_flags
                .contains(vk::MemoryPropertyFlags::HOST_CACHED),
            flags: kind.property_flags,
            mapped: None,
            backing: Backing::Imported {
                device: ctx.vk.clone(),
                raw,
                _credit: credit,
            },
            _device: ctx.renderer.allocation_owner(),
        }
    }

    pub(super) fn host_imported(
        ctx: &Context,
        chunk: Arc<super::host_import::HostImportChunk>,
        pool_pin: Arc<dyn std::any::Any + Send + Sync>,
        canonical_ptr: NonNull<u8>,
        bytes: u64,
    ) -> Self {
        let flags = chunk.flags();
        Self {
            bytes,
            host_cached: flags.contains(vk::MemoryPropertyFlags::HOST_CACHED),
            flags,
            mapped: Some(canonical_ptr.as_ptr() as usize),
            backing: Backing::HostImported {
                _chunk: chunk,
                _pool_pin: pool_pin,
            },
            _device: ctx.renderer.allocation_owner(),
        }
    }

    pub(super) fn host_imported_sparse(
        ctx: &Context,
        sparse: Arc<super::host_import::SparseHostPool>,
        canonical_ptr: NonNull<u8>,
        bytes: u64,
    ) -> Self {
        let flags = sparse.flags();
        Self {
            bytes,
            host_cached: flags.contains(vk::MemoryPropertyFlags::HOST_CACHED),
            flags,
            mapped: Some(canonical_ptr.as_ptr() as usize),
            backing: Backing::HostImportedSparse { sparse },
            _device: ctx.renderer.allocation_owner(),
        }
    }
}

pub(crate) fn allocate(
    ctx: &Arc<Context>,
    request: Request,
    required: vk::MemoryPropertyFlags,
    site: &'static std::panic::Location<'static>,
) -> Result<Memory, Error> {
    let map = required
        .contains(vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT);
    bind(
        ctx,
        request,
        native_vk::GpuRequest {
            required,
            preferred: vk::MemoryPropertyFlags::empty(),
            memory_type_bits: 0,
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

pub(super) fn buffer_requirements(
    ctx: &Context,
    info: &vk::BufferCreateInfo<'_>,
) -> vk::MemoryRequirements {
    let query = vk::DeviceBufferMemoryRequirements::default().create_info(info);
    let mut out = vk::MemoryRequirements2::default();
    unsafe {
        ctx.vk
            .get_device_buffer_memory_requirements(&query, &mut out);
    }
    out.memory_requirements
}

pub(super) fn create_aligned_buffer(
    ctx: &Arc<Context>,
    info: &vk::BufferCreateInfo<'_>,
    required: vk::MemoryPropertyFlags,
    min_alignment: u64,
    site: &'static std::panic::Location<'static>,
) -> Result<(vk::Buffer, Memory), Error> {
    let map = required
        .contains(vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT);
    let (handle, gpu) = unsafe {
        ctx.renderer.allocator().create_aligned_buffer(
            info,
            native_vk::GpuRequest {
                required,
                preferred: vk::MemoryPropertyFlags::empty(),
                memory_type_bits: 0,
                dedicated: false,
                map,
            },
            min_alignment,
        )
    }?;
    Ok((handle, Memory::from_gpu(ctx, gpu, site)))
}

pub(super) fn create_aligned_buffer_type(
    ctx: &Arc<Context>,
    info: &vk::BufferCreateInfo<'_>,
    index: u32,
    dedicated: bool,
    min_alignment: u64,
    site: &'static std::panic::Location<'static>,
) -> Result<(vk::Buffer, Memory), Error> {
    let kind = ctx.heaps.memory_types[index as usize];
    let map = kind
        .property_flags
        .contains(vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT);
    let (handle, gpu) = unsafe {
        ctx.renderer.allocator().create_aligned_buffer(
            info,
            native_vk::GpuRequest {
                required: vk::MemoryPropertyFlags::empty(),
                preferred: vk::MemoryPropertyFlags::empty(),
                memory_type_bits: 1 << index,
                dedicated,
                map,
            },
            min_alignment,
        )
    }?;
    Ok((handle, Memory::from_gpu(ctx, gpu, site)))
}

fn bind(
    ctx: &Context,
    request: Request,
    create: native_vk::GpuRequest,
    site: &'static std::panic::Location<'static>,
) -> Result<Memory, Error> {
    let allocator = ctx.renderer.allocator();
    let gpu = unsafe {
        match request.resource {
            Resource::Buffer(buffer) => {
                let lease = allocator.allocate_buffer(buffer, create)?;
                lease.bind_buffer(buffer)?;
                lease
            }
            Resource::Image(image) => {
                let lease = allocator.allocate_image(image, create)?;
                lease.bind_image(image)?;
                lease
            }
        }
    };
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

#[derive(Clone, Copy)]
pub(super) enum Resource {
    Buffer(vk::Buffer),
    Image(vk::Image),
}

/// Exact size and compatible memory types for placement and headroom policy.
#[derive(Clone, Copy)]
pub(crate) struct Request {
    pub(crate) requirements: vk::MemoryRequirements,
    pub(super) resource: Resource,
    pub(super) dedicated: bool,
}

impl Request {
    pub(crate) fn buffer(ctx: &Context, buffer: vk::Buffer) -> Self {
        Self {
            requirements: unsafe { ctx.vk.get_buffer_memory_requirements(buffer) },
            resource: Resource::Buffer(buffer),
            dedicated: false,
        }
    }

    pub(crate) fn image(ctx: &Context, image: vk::Image) -> Self {
        Self {
            requirements: unsafe { ctx.vk.get_image_memory_requirements(image) },
            resource: Resource::Image(image),
            dedicated: false,
        }
    }
}
