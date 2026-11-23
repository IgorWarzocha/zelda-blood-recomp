//! A resource leases an exact region of its original physical allocation.
use super::{block::Block, pool, request::Request};
use crate::{Error, context::Context};
use ash::vk;
use std::{
    ptr::NonNull,
    sync::{Arc, Weak},
};

pub(crate) struct Memory {
    pub(crate) bytes: u64,
    pub(crate) raw: vk::DeviceMemory,
    pub(crate) offset: u64,
    pub(super) host_cached: bool,
    pub(crate) block: Arc<Block>,
    recycle: Option<(Weak<std::sync::Mutex<pool::State>>, pool::Key)>,
}

impl Memory {
    pub(super) fn new(
        block: Arc<Block>,
        offset: u64,
        bytes: u64,
        recycle: Option<(Weak<std::sync::Mutex<pool::State>>, pool::Key)>,
        reused: bool,
    ) -> Self {
        block.stats.lease(bytes, recycle.is_some(), reused);
        Self {
            bytes,
            raw: block.raw,
            offset,
            host_cached: block.flags.contains(vk::MemoryPropertyFlags::HOST_CACHED),
            block,
            recycle,
        }
    }

    /// Mapping is not a byte-readiness proof. Callers retain their exact
    /// producer completion and CPU visibility contracts independently.
    #[track_caller]
    pub(crate) fn mapped(&self) -> Result<NonNull<u8>, Error> {
        let base = self.block.mapped()?;
        // Vulkan requirements and the allocator bound this lease to its block.
        Ok(unsafe { NonNull::new_unchecked(base.as_ptr().add(self.offset as usize)) })
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        if let Some((owner, key)) = &self.recycle {
            pool::release(owner, *key, &self.block, self.offset, self.bytes);
        }
        self.block.stats.release(self.bytes);
    }
}

pub(crate) fn allocate(
    ctx: &Arc<Context>,
    request: Request,
    required: vk::MemoryPropertyFlags,
    site: &'static std::panic::Location<'static>,
) -> Result<Memory, Error> {
    let index = memory_type(ctx, request.requirements, required)
        .ok_or(Error::NoDevice("no suitable Vulkan memory type"))?;
    allocate_type(ctx, request, index, site)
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
    system_buffer_type_with(ctx, r, vk::MemoryPropertyFlags::empty())
}

pub(super) fn system_buffer_type_with(
    ctx: &Context,
    r: vk::MemoryRequirements,
    flags: vk::MemoryPropertyFlags,
) -> Option<u32> {
    (0..ctx.heaps.memory_type_count).find(|&i| {
        let t = ctx.heaps.memory_types[i as usize];
        r.memory_type_bits & (1 << i) != 0
            && t.property_flags.contains(
                vk::MemoryPropertyFlags::HOST_VISIBLE
                    | vk::MemoryPropertyFlags::HOST_COHERENT
                    | flags,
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
    ctx: &Arc<Context>,
    request: Request,
    index: u32,
    site: &'static std::panic::Location<'static>,
) -> Result<Memory, Error> {
    ctx.allocations.allocate(ctx, request, index, site)
}
