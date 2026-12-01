//! Device memory through AMD VMA (vk-mem 0.5, VulkanMemoryAllocator 3.3).
//!
//! Host maps stay `HOST_COHERENT`.
//! vk-mem 0.5 cannot attach a per-allocation `VkMemoryAllocateInfo` pNext, so
//! DMA-BUF and host-pointer imports stay direct `vkAllocateMemory`.

use ash::vk;
use std::any::Any;
use std::collections::HashMap;
use std::panic::Location;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};
use vk_mem::{Alloc, AllocationCreateFlags, AllocationCreateInfo, MemoryUsage};

use crate::error::Error;

mod audit {
    use super::*;

    #[derive(Default)]
    struct Entry {
        live_count: u64,
        live_bytes: u64,
        total_allocs: u64,
        total_bytes: u64,
    }

    struct State {
        entries: HashMap<(&'static str, u32, u32), Entry>,
        last_report: Instant,
    }

    pub(super) fn enabled() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("ZELDA_GPU_MEMORY_AUDIT").is_some_and(|v| v == "1"))
    }

    fn state() -> &'static Mutex<State> {
        static STATE: OnceLock<Mutex<State>> = OnceLock::new();
        STATE.get_or_init(|| {
            Mutex::new(State {
                entries: HashMap::new(),
                last_report: Instant::now(),
            })
        })
    }

    pub(super) fn record_alloc(loc: &'static Location<'static>, memory_type: u32, size: u64) {
        let mut s = state().lock().unwrap_or_else(|p| p.into_inner());
        let e = s.entries.entry((loc.file(), loc.line(), memory_type)).or_default();
        e.live_count += 1;
        e.live_bytes += size;
        e.total_allocs += 1;
        e.total_bytes += size;
        if s.last_report.elapsed() >= Duration::from_secs(5) {
            s.last_report = Instant::now();
            let mut rows: Vec<_> = s
                .entries
                .iter()
                .filter(|(_, v)| v.live_bytes > 0)
                .map(|(&(f, l, mt), v)| (v.live_bytes, v.live_count, v.total_allocs, mt, f, l))
                .collect();
            rows.sort_unstable_by(|a, b| b.0.cmp(&a.0));
            let total_live: u64 = rows.iter().map(|r| r.0).sum();
            eprintln!(
                "vk.gpu_memory_audit total_vma_live={:.1}MiB top_sites:",
                total_live as f64 / 1048576.0
            );
            for (live_b, live_c, tot_a, mt, f, l) in rows.into_iter().take(12) {
                eprintln!(
                    "  live={:.1}MiB ({} live, {} total) mt={} {}:{}",
                    live_b as f64 / 1048576.0,
                    live_c,
                    tot_a,
                    mt,
                    f,
                    l
                );
            }
        }
    }

    pub(super) fn record_free(loc: &'static Location<'static>, memory_type: u32, size: u64) {
        let mut s = state().lock().unwrap_or_else(|p| p.into_inner());
        if let Some(e) = s.entries.get_mut(&(loc.file(), loc.line(), memory_type)) {
            e.live_count = e.live_count.saturating_sub(1);
            e.live_bytes = e.live_bytes.saturating_sub(size);
        }
    }
}

/// Direct `vkAllocateMemory` import of a guest `memfd` slice exported via `/dev/udmabuf`
/// and imported with `VK_EXT_external_memory_dma_buf`.
///
/// `Drop` always runs `vkFreeMemory` BEFORE dropping `_owner` (the `memfd` canonical
/// mapping lease) and `_device_owner` (keeping `VkDevice` alive).
pub struct HostImportedMemory {
    device: ash::Device,
    pub memory: vk::DeviceMemory,
    pub size: u64,
    pub memory_type: u32,
    pub flags: vk::MemoryPropertyFlags,
    pub host_ptr: usize,
    _owner: Arc<dyn Any + Send + Sync>,
    _device_owner: Arc<dyn Send + Sync>,
}

impl Drop for HostImportedMemory {
    fn drop(&mut self) {
        if self.memory != vk::DeviceMemory::null() {
            unsafe { self.device.free_memory(self.memory, None) };
            self.memory = vk::DeviceMemory::null();
        }
    }
}

impl std::fmt::Debug for HostImportedMemory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostImportedMemory")
            .field("memory", &self.memory)
            .field("size", &self.size)
            .field("memory_type", &self.memory_type)
            .finish()
    }
}

struct Inner {
    allocator: vk_mem::Allocator,
}

pub struct DeviceAllocator {
    inner: RwLock<Option<Arc<Inner>>>,
    props: vk::PhysicalDeviceMemoryProperties,
    coherent_system_bits: u32,
    budget: bool,
}

pub struct GpuAllocation {
    inner: Arc<Inner>,
    allocation: vk_mem::Allocation,
    pub memory: vk::DeviceMemory,
    pub offset: u64,
    pub size: u64,
    pub memory_type: u32,
    pub flags: vk::MemoryPropertyFlags,
    pub mapped: Option<usize>,
    audit_site: Option<&'static Location<'static>>,
}

impl GpuAllocation {
    pub fn retag_audit(&mut self, site: &'static Location<'static>) {
        if let Some(old) = self.audit_site.replace(site) {
            audit::record_free(old, self.memory_type, self.size);
            audit::record_alloc(site, self.memory_type, self.size);
        }
    }
    pub unsafe fn bind_buffer(&self, buffer: vk::Buffer) -> Result<(), vk::Result> {
        unsafe {
            self.inner
                .allocator
                .bind_buffer_memory(&self.allocation, buffer)
        }
    }

    pub unsafe fn bind_image(&self, image: vk::Image) -> Result<(), vk::Result> {
        unsafe {
            self.inner
                .allocator
                .bind_image_memory(&self.allocation, image)
        }
    }
}

impl Drop for GpuAllocation {
    fn drop(&mut self) {
        if let Some(site) = self.audit_site {
            audit::record_free(site, self.memory_type, self.size);
        }
        unsafe { self.inner.allocator.free_memory(&mut self.allocation) };
    }
}

impl std::fmt::Debug for GpuAllocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.memory.fmt(f)
    }
}

pub struct Request {
    pub required: vk::MemoryPropertyFlags,
    pub preferred: vk::MemoryPropertyFlags,
    pub memory_type_bits: u32,
    pub dedicated: bool,
    pub map: bool,
}

impl DeviceAllocator {
    pub(super) unsafe fn new(
        instance: &ash::Instance,
        device: &ash::Device,
        physical: vk::PhysicalDevice,
        budget: bool,
        buffer_device_address: bool,
        usage_flags2: bool,
    ) -> Result<Self, vk::Result> {
        let mut flags = vk_mem::AllocatorCreateFlags::empty();
        if budget {
            flags |= vk_mem::AllocatorCreateFlags::EXT_MEMORY_BUDGET;
        }
        if buffer_device_address {
            flags |= vk_mem::AllocatorCreateFlags::BUFFER_DEVICE_ADDRESS;
        }
        if usage_flags2 {
            flags |= vk_mem::AllocatorCreateFlags::KHR_MAINTENANCE5;
        }
        let mut info = vk_mem::AllocatorCreateInfo::new(instance, device, physical);
        info.flags = flags;
        info.vulkan_api_version = super::instance::API_VERSION;
        let allocator = unsafe { vk_mem::Allocator::new(info) }?;
        let props = *unsafe { allocator.get_memory_properties() };
        Ok(Self {
            inner: RwLock::new(Some(Arc::new(Inner { allocator }))),
            props,
            coherent_system_bits: coherent_system_bits(&props),
            budget,
        })
    }

    fn inner(&self) -> Result<Arc<Inner>, vk::Result> {
        self.inner
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .ok_or(vk::Result::ERROR_DEVICE_LOST)
    }

    /// The logical device may be destroyed only after VMA and all its leases.
    pub(in crate::gpu) fn shutdown(&self) -> bool {
        let mut slot = self.inner.write().unwrap_or_else(|p| p.into_inner());
        if slot
            .as_ref()
            .is_some_and(|inner| Arc::strong_count(inner) != 1)
        {
            return false;
        }
        drop(slot.take());
        true
    }

    fn place(&self, request: Request) -> AllocationCreateInfo {
        let mut flags = AllocationCreateFlags::empty();
        if request.dedicated {
            flags |= AllocationCreateFlags::DEDICATED_MEMORY;
        }
        if self.budget {
            flags |= AllocationCreateFlags::WITHIN_BUDGET;
        }
        if request.map {
            flags |= AllocationCreateFlags::MAPPED
                | if request
                    .required
                    .contains(vk::MemoryPropertyFlags::HOST_CACHED)
                    || request
                        .preferred
                        .contains(vk::MemoryPropertyFlags::HOST_CACHED)
                {
                    AllocationCreateFlags::HOST_ACCESS_RANDOM
                } else {
                    AllocationCreateFlags::HOST_ACCESS_SEQUENTIAL_WRITE
                };
        }
        AllocationCreateInfo {
            flags,
            usage: MemoryUsage::Unknown,
            required_flags: request.required,
            preferred_flags: request.preferred,
            memory_type_bits: request.memory_type_bits,
            ..AllocationCreateInfo::default()
        }
    }

    fn finish(
        &self,
        inner: Arc<Inner>,
        allocation: vk_mem::Allocation,
        site: &'static Location<'static>,
    ) -> GpuAllocation {
        let base = inner.allocator.get_allocation_info(&allocation);
        let flags = self.props.memory_types[base.memory_type as usize].property_flags;
        let audit_site = if audit::enabled() {
            audit::record_alloc(site, base.memory_type, base.size);
            Some(site)
        } else {
            None
        };
        GpuAllocation {
            inner,
            allocation,
            memory: base.device_memory,
            offset: base.offset,
            size: base.size,
            memory_type: base.memory_type,
            flags,
            mapped: std::ptr::NonNull::new(base.mapped_data as *mut u8)
                .map(|pointer| pointer.as_ptr() as usize),
            audit_site,
        }
    }

    /// Coherent system-memory types, excluding device-local and device-coherent heaps.
    /// Zero means no such type; callers then leave the mask unrestricted.
    pub(in crate::gpu) fn coherent_system_bits(&self) -> u32 {
        self.coherent_system_bits
    }

    /// # Safety
    /// `buffer` must be live and belong to this allocator's logical device.
    #[track_caller]
    pub unsafe fn allocate_buffer(
        &self,
        buffer: vk::Buffer,
        request: Request,
    ) -> Result<GpuAllocation, vk::Result> {
        let site = Location::caller();
        let create = self.place(request);
        let inner = self.inner()?;
        let allocation = unsafe { inner.allocator.allocate_memory_for_buffer(buffer, &create) }?;
        Ok(self.finish(inner, allocation, site))
    }

    /// Create and bind using the original buffer's requirements, an optional
    /// restricted type mask, and an extra minimum offset alignment.
    ///
    /// # Safety
    /// `info` and its pNext chain must be valid for this logical device.
    /// `min_alignment` must be a nonzero power of two. The caller owns
    /// destruction of the returned buffer before dropping its allocation.
    #[track_caller]
    pub unsafe fn create_aligned_buffer(
        &self,
        info: &vk::BufferCreateInfo<'_>,
        request: Request,
        min_alignment: u64,
    ) -> Result<(vk::Buffer, GpuAllocation), vk::Result> {
        let site = Location::caller();
        let create = self.place(request);
        let inner = self.inner()?;
        let (buffer, allocation) = unsafe {
            inner
                .allocator
                .create_buffer_with_alignment(info, &create, min_alignment)
        }?;
        Ok((buffer, self.finish(inner, allocation, site)))
    }

    /// # Safety
    /// `image` must be live and belong to this allocator's logical device.
    #[track_caller]
    pub unsafe fn allocate_image(
        &self,
        image: vk::Image,
        request: Request,
    ) -> Result<GpuAllocation, vk::Result> {
        let site = Location::caller();
        let create = self.place(request);
        let inner = self.inner()?;
        let allocation = unsafe { inner.allocator.allocate_memory_for_image(image, &create) }?;
        Ok(self.finish(inner, allocation, site))
    }

    pub(in crate::gpu) fn bind_local_image(
        &self,
        image: vk::Image,
    ) -> Result<GpuAllocation, vk::Result> {
        let lease = unsafe {
            self.allocate_image(
                image,
                Request {
                    required: vk::MemoryPropertyFlags::DEVICE_LOCAL,
                    preferred: vk::MemoryPropertyFlags::empty(),
                    memory_type_bits: 0,
                    dedicated: false,
                    map: false,
                },
            )
        }?;
        unsafe { lease.bind_image(image) }?;
        Ok(lease)
    }

    /// Direct `vkAllocateMemory` DMA-BUF import (`VK_EXT_external_memory_dma_buf`)
    /// from a `/dev/udmabuf` fd backed by a guest `Shared` (`memfd`) slice.
    ///
    /// # Safety
    /// `fd` must be a valid Linux `dma_buf` fd covering `[ptr, ptr + size)` of the
    /// `Shared` canonical mapping, which must remain mapped read-write and valid
    /// until `_owner` drops after `vkFreeMemory`.
    #[cfg(target_os = "linux")]
    pub(in crate::gpu) unsafe fn import_host_memory(
        &self,
        device: &ash::Device,
        ext: &ash::khr::external_memory_fd::Device,
        fd: std::os::fd::OwnedFd,
        ptr: NonNull<u8>,
        size: u64,
        required_type_bits: u32,
        owner: Arc<dyn Any + Send + Sync>,
        device_owner: Arc<dyn Send + Sync>,
    ) -> Result<HostImportedMemory, vk::Result> {
        use std::os::fd::{AsRawFd, IntoRawFd};

        let mut fd_props = vk::MemoryFdPropertiesKHR::default();
        unsafe {
            ext.get_memory_fd_properties(
                vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT,
                fd.as_raw_fd(),
                &mut fd_props,
            )
        }?;
        let compatible = if required_type_bits != 0 {
            fd_props.memory_type_bits & required_type_bits
        } else {
            fd_props.memory_type_bits
        };
        let coherent =
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        let cached_coherent = coherent | vk::MemoryPropertyFlags::HOST_CACHED;
        let pick_system = |required: vk::MemoryPropertyFlags| {
            (0..self.props.memory_type_count).find(|&index| {
                let kind = self.props.memory_types[index as usize];
                let heap = self.props.memory_heaps[kind.heap_index as usize];
                compatible & (1 << index) != 0
                    && kind.property_flags.contains(required)
                    && !kind.property_flags.intersects(
                        vk::MemoryPropertyFlags::PROTECTED
                            | vk::MemoryPropertyFlags::DEVICE_COHERENT_AMD,
                    )
                    && !heap.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL)
            })
        };
        let memory_type = pick_system(cached_coherent)
            .or_else(|| pick_system(coherent))
            .or_else(|| {
                (0..self.props.memory_type_count).find(|&index| {
                    compatible & (1 << index) != 0
                        && self.props.memory_types[index as usize]
                            .property_flags
                            .contains(coherent)
                })
            })
            .ok_or(vk::Result::ERROR_FEATURE_NOT_PRESENT)?;
        let flags = self.props.memory_types[memory_type as usize].property_flags;
        let mut alloc_flags =
            vk::MemoryAllocateFlagsInfo::default().flags(vk::MemoryAllocateFlags::DEVICE_ADDRESS);
        let mut import_info = vk::ImportMemoryFdInfoKHR::default()
            .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT)
            .fd(fd.as_raw_fd());
        let alloc_info = vk::MemoryAllocateInfo::default()
            .allocation_size(size)
            .memory_type_index(memory_type)
            .push_next(&mut alloc_flags)
            .push_next(&mut import_info);
        // Vulkan takes ownership of `fd` ONLY on `Ok`. On `Err`, `OwnedFd` closes it on drop.
        let memory = unsafe { device.allocate_memory(&alloc_info, None) }?;
        let _ = fd.into_raw_fd();
        Ok(HostImportedMemory {
            device: device.clone(),
            memory,
            size,
            memory_type,
            flags,
            host_ptr: ptr.as_ptr() as usize,
            _owner: owner,
            _device_owner: device_owner,
        })
    }
}

fn coherent_system_bits(props: &vk::PhysicalDeviceMemoryProperties) -> u32 {
    let mut bits = 0u32;
    for index in 0..props.memory_type_count {
        let kind = props.memory_types[index as usize];
        let heap = props.memory_heaps[kind.heap_index as usize];
        if kind.property_flags.contains(
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
        ) && !kind.property_flags.intersects(
            vk::MemoryPropertyFlags::PROTECTED | vk::MemoryPropertyFlags::DEVICE_COHERENT_AMD,
        ) && !heap.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL)
        {
            bits |= 1 << index;
        }
    }
    bits
}

pub(in crate::gpu) fn allocation_error(result: vk::Result) -> Error {
    match result {
        vk::Result::ERROR_FEATURE_NOT_PRESENT => Error::Unsupported,
        vk::Result::ERROR_DEVICE_LOST => Error::DeviceLost,
        _ => {
            eprintln!("vk memory: {result:?}");
            Error::Memory
        }
    }
}
