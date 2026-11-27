//! One original Vulkan allocation and, when requested, its one coherent mapping.
use super::{audit, request::Resource, stats::Counters};
use crate::{Error, context::Context};
use ash::vk;
use std::{
    ptr::NonNull,
    sync::{Arc, Mutex, OnceLock, atomic::Ordering::Relaxed},
};

pub(crate) struct Block {
    pub(super) raw: vk::DeviceMemory,
    pub(crate) bytes: u64,
    pub(super) flags: vk::MemoryPropertyFlags,
    pub(super) stats: Arc<Counters>,
    // This is an independent Vulkan lifetime loan, not Arc<Context>. The
    // allocator may retain idle blocks without a Context -> block -> Context cycle.
    device: native_vk::graphics::RetainedDevice,
    mapped: OnceLock<usize>,
    map_lock: Mutex<()>,
    _charge: Option<audit::Charge>,
    #[cfg(target_os = "linux")]
    _import: Option<super::dma_buf::Credit>,
}

impl Block {
    pub(crate) fn imported_readonly(&self) -> bool {
        #[cfg(target_os = "linux")]
        return self._import.is_some();
        #[cfg(not(target_os = "linux"))]
        return false;
    }

    pub(super) fn new(
        ctx: &Context,
        bytes: u64,
        index: u32,
        bda: bool,
        dedicated: Option<Resource>,
        site: &'static std::panic::Location<'static>,
        stats: &Arc<Counters>,
    ) -> Result<Arc<Self>, Error> {
        let memory_type = ctx.heaps.memory_types[index as usize];
        let heap = memory_type.heap_index;
        if ctx.heaps.memory_heaps[heap as usize]
            .flags
            .contains(vk::MemoryHeapFlags::DEVICE_LOCAL)
        {
            ctx.preflight_memory(bytes)?;
        }
        let mut flags =
            vk::MemoryAllocateFlagsInfo::default().flags(vk::MemoryAllocateFlags::DEVICE_ADDRESS);
        let mut one = vk::MemoryDedicatedAllocateInfo::default();
        if let Some(resource) = dedicated {
            one = match resource {
                Resource::Buffer(b) => one.buffer(b),
                Resource::Image(i) => one.image(i),
            };
        }
        let mut alloc = vk::MemoryAllocateInfo::default()
            .allocation_size(bytes)
            .memory_type_index(index);
        if bda {
            alloc = alloc.push_next(&mut flags);
        }
        if dedicated.is_some() {
            alloc = alloc.push_next(&mut one);
        }
        let probe = platform::frame_trace::event_enabled("nvn_allocate_memory").then(|| {
            (
                platform::frame_trace::thread_cpu_ns(),
                platform::frame_trace::now_ns(),
            )
        });
        stats.allocation_calls.fetch_add(1, Relaxed);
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
                    "site={site} heap={heap} memory_type={index} bytes={bytes} begin_ns={begin} end_ns={end} cpu_ns={} success={} result_code={result_code} dedicated={}",
                    cpu.map_or(-1, i128::from),
                    result.is_ok(),
                    dedicated.is_some(),
                ),
            );
        }
        let raw = result?;
        Ok(Self::adopt(
            ctx,
            raw,
            bytes,
            index,
            site,
            stats,
            #[cfg(target_os = "linux")]
            None,
        ))
    }

    pub(super) fn adopt(
        ctx: &Context,
        raw: vk::DeviceMemory,
        bytes: u64,
        index: u32,
        site: &'static std::panic::Location<'static>,
        stats: &Arc<Counters>,
        #[cfg(target_os = "linux")] import: Option<super::dma_buf::Credit>,
    ) -> Arc<Self> {
        let memory_type = ctx.heaps.memory_types[index as usize];
        stats.blocks.fetch_add(1, Relaxed);
        stats.reserved_bytes.fetch_add(bytes, Relaxed);
        Arc::new(Self {
            raw,
            bytes,
            flags: memory_type.property_flags,
            stats: stats.clone(),
            device: ctx.renderer.clone(),
            mapped: OnceLock::new(),
            map_lock: Mutex::new(()),
            _charge: audit::Charge::new(memory_type.heap_index, site, bytes),
            #[cfg(target_os = "linux")]
            _import: import,
        })
    }

    #[track_caller]
    pub(super) fn mapped(&self) -> Result<NonNull<u8>, Error> {
        if !self.flags.contains(
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
        ) || self.bytes > isize::MAX as u64
        {
            return Err(Error::Invalid(
                "native allocation requires coherent host mapping",
            ));
        }
        #[cfg(target_os = "linux")]
        if self._import.is_some() {
            return Err(Error::Invalid(
                "immutable imported allocation is not host mapped",
            ));
        }
        let mapped = |pointer| NonNull::new(pointer as *mut u8).expect("successful Vulkan mapping");
        if let Some(&pointer) = self.mapped.get() {
            return Ok(mapped(pointer));
        }
        let _mapping = self.map_lock.lock().unwrap();
        if let Some(&pointer) = self.mapped.get() {
            return Ok(mapped(pointer));
        }
        self.stats.map_calls.fetch_add(1, Relaxed);
        let probe = platform::frame_trace::event_enabled("nvn_map_memory")
            .then(platform::frame_trace::now_ns);
        let result = unsafe {
            self.device
                .device()
                .map_memory(self.raw, 0, self.bytes, vk::MemoryMapFlags::empty())
        };
        if let Some(begin) = probe {
            platform::frame_trace::event(
                "nvn_map_memory",
                format_args!(
                    "bytes={} begin_ns={begin} end_ns={} success={}",
                    self.bytes,
                    platform::frame_trace::now_ns(),
                    result.is_ok(),
                ),
            );
        }
        // A failed map remains an ordinary failure; it does not poison later
        // resources that can use the same physical block successfully.
        let pointer = result? as usize;
        self.mapped
            .set(pointer)
            .expect("one original block mapping");
        Ok(mapped(pointer))
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        unsafe {
            if self.mapped.get().is_some() {
                self.device.device().unmap_memory(self.raw);
            }
            self.device.device().free_memory(self.raw, None);
        }
        self.stats.blocks.fetch_sub(1, Relaxed);
        self.stats.reserved_bytes.fetch_sub(self.bytes, Relaxed);
    }
}
