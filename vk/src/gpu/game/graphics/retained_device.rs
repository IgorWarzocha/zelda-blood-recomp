//! Device loan for pre-encoded native command lists. The renderer remains the
//! sole owner of queue synchronisation, device destruction and the SDL surface.
use super::super::{GameRenderer, submission::DeviceLifetime};
use super::retained_heap::NATIVE_HEAP_END;
pub use crate::gpu::memory::HostImportedMemory;
use crate::gpu::{buffer, descriptor_heap::Heap, logical::Logical};
use ash::vk;
use std::any::Any;
use std::ptr::NonNull;
use std::sync::{Arc, MutexGuard};

/// Limits retained only after EXT generated commands and descriptor heaps are enabled.
#[derive(Clone, Copy, Debug)]
pub struct GeneratedCommandsCaps {
    pub stages: vk::ShaderStageFlags,
    pub max_sequences: u32,
    pub max_tokens: u32,
    pub max_token_offset: u32,
    pub max_stride: u32,
    pub vulkan_index_buffer: bool,
    pub multi_draw_indirect_count: bool,
}
/// Device facts used when choosing an executable shader variant. These are the
/// enabled features, not a promise based on a vendor or a Vulkan version.
#[derive(Clone, Debug)]
pub struct GpuCaps {
    pub core: vk::PhysicalDeviceFeatures,
    pub limits: vk::PhysicalDeviceLimits,
    pub max_buffer_allocation_bytes: u64,
    pub subgroup_size: u32,
    /// `maxComputeWorkgroupSubgroups`. A 32-lane compute, task, or mesh
    /// workgroup may hold at most 32 times this many invocations.
    pub max_compute_workgroup_subgroups: u32,
    pub subgroup32_stages: vk::ShaderStageFlags,
    pub subgroup_stages: vk::ShaderStageFlags,
    pub subgroup_operations: vk::SubgroupFeatureFlags,
    pub float16: bool,
    pub int8: bool,
    pub storage8: bool,
    pub storage16: bool,
    pub runtime_arrays: bool,
    pub partial_descriptors: bool,
    pub sampled_nonuniform: bool,
    pub storage_nonuniform: bool,
    pub int64_buffer_atomics: bool,
    pub int64_shared_atomics: bool,
    pub preserved_float16: bool,
    pub shader_fma_float16: bool,
    pub shader_fma_float32: bool,
    pub denorm_flush_32: bool,
    pub mirror_clamp: bool,
    pub samplers: super::SamplerCapabilities,
    pub dynamic_texture_offsets: bool,
    pub pipeline_cache_control: bool,
    pub driver_pipeline_key: Option<(u32, [u8; 32])>,
    /// The retained graphics ABI can use descriptor heaps instead of sets.
    pub graphics_descriptor_heap: bool,
    pub generated_commands: Option<GeneratedCommandsCaps>,
    pub dynamic_vertex_input: bool,
    pub vertex_divisors: super::VertexDivisorCaps,
    pub dynamic_state3: super::DynamicState3Caps,
    pub graphics_pipeline_library: bool,
    pub dynamic_rendering_local_read: bool,
    pub validation_layers: bool,
    pub cooperative_matrix: bool,
    pub vulkan_memory_model: bool,
    pub depth_clip_control: bool,
    pub provoking_last: bool,
    pub mesh_shader: bool,
    pub conditional_rendering: bool,
    pub task_shader: bool,
    pub mesh_groups: [u32; 3],
    pub mesh_group_total: u32,
    pub task_groups: [u32; 3],
    pub task_group_total: u32,
    pub null_descriptor: bool,
    pub fragment_rates: Option<Arc<super::FragmentRateCaps>>,
    pub mesh_rate: bool,
    pub index8: bool,
    /// Nonzero only when DEVICE calibration is enabled on the graphics device.
    pub timestamp_bits: u32,
    pub fsr: Option<fsr::Facts>,
}

impl GpuCaps {
    /// True when dynamic vertex input is active without validation layers,
    /// allowing 32-bit Vertex SPIR-V inputs to use a single canonical form.
    pub fn canonical_vertex_inputs(&self) -> bool {
        self.dynamic_vertex_input && !self.validation_layers
    }
}
#[derive(Clone)]
pub struct RetainedDevice {
    pub(super) owner: Arc<DeviceLifetime>,
    pub physical: vk::PhysicalDevice,
    pub caps: GpuCaps,
    pub heaps: vk::PhysicalDeviceMemoryProperties,
    pub name: String,
}
impl GameRenderer {
    pub fn retained_device(&self) -> RetainedDevice {
        let l = &self.logical;
        let mesh = l.mesh_limits.as_ref();
        let timestamp_bits = if l.calibrated_timestamps {
            (unsafe {
                self.loaded
                    .instance()
                    .get_physical_device_queue_family_properties(self.adapter.physical)
            })[l.family as usize]
                .timestamp_valid_bits
        } else {
            0
        };
        RetainedDevice {
            owner: self.lifetime.clone(),
            physical: self.adapter.physical,
            heaps: self.adapter.memory,
            name: self.adapter.name.clone(),
            caps: GpuCaps {
                core: l.core_features,
                limits: l.limits,
                max_buffer_allocation_bytes: l.max_readback_size,
                subgroup_size: l.native_subgroup_size,
                max_compute_workgroup_subgroups: l.max_compute_subgroups,
                subgroup32_stages: l.native_subgroup32_stages,
                subgroup_stages: l.native_subgroup_stages,
                subgroup_operations: l.native_subgroup_operations,
                float16: l.shader_float16,
                int8: l.shader_int8,
                storage8: l.storage_buffer8,
                storage16: l.storage_buffer16,
                runtime_arrays: l.native_bindless,
                partial_descriptors: l.partial_descriptors,
                sampled_nonuniform: l.native_bindless,
                storage_nonuniform: l.storage_nonuniform,
                int64_buffer_atomics: l.buffer_int64_atomics,
                int64_shared_atomics: l.shared_int64_atomics,
                preserved_float16: l.preserved_float16,
                shader_fma_float16: l.shader_fma_float16,
                shader_fma_float32: l.shader_fma_float32,
                denorm_flush_32: l.denorm_flush_32,
                mirror_clamp: l.sampler_mirror_clamp_to_edge,
                samplers: l.samplers.caps,
                dynamic_texture_offsets: l.dynamic_texture_offsets,
                pipeline_cache_control: l.pipeline_cache_control,
                driver_pipeline_key: l.driver_pipeline_key,
                graphics_descriptor_heap: graphics_heap(l).is_some(),
                generated_commands: l.generated_commands,
                dynamic_vertex_input: l.vertex_input.is_some(),
                vertex_divisors: l.vertex_divisors,
                dynamic_state3: l.dynamic_state3,
                graphics_pipeline_library: l.graphics_pipeline_library,
                dynamic_rendering_local_read: l.dynamic_rendering_local_read,
                validation_layers: l.validation_layers,
                cooperative_matrix: l.cooperative_matrix,
                vulkan_memory_model: l.vulkan_memory_model,
                depth_clip_control: l.depth_clip_control,
                provoking_last: l.provoking_last,
                mesh_shader: l.mesh.is_some(),
                conditional_rendering: l.conditional_rendering && l.buffer_device_address,
                task_shader: l.task,
                mesh_groups: mesh.map_or([0; 3], |m| m.mesh_count),
                mesh_group_total: mesh.map_or(0, |m| m.mesh_total),
                task_groups: mesh.map_or([0; 3], |m| m.task_count),
                task_group_total: mesh.map_or(0, |m| m.task_total),
                null_descriptor: l.null_descriptor,
                fragment_rates: l.shading_rate.as_ref().map(|rates| Arc::new(rates.clone())),
                mesh_rate: l.primitive_rate_mesh,
                index8: l.index_type_uint8,
                timestamp_bits,
                fsr: l.fsr.clone(),
            },
        }
    }
}

fn graphics_heap(logical: &Logical) -> Option<&Heap> {
    let native = logical.native_graphics.as_ref()?;
    (logical.native_bindless && native.heap.properties.max_push_data >= NATIVE_HEAP_END)
        .then_some(&native.heap)
}

impl RetainedDevice {
    /// Exact physical buffer class on the successfully enabled logical device.
    /// It does not qualify a particular fd, memory type, backing or lifetime.
    pub fn graphics_storage_dma_buf(&self) -> Option<&super::GraphicsStorageImport> {
        self.owner.logical.dma_buf_storage.as_ref()
    }

    /// Required alignment (bytes) for `/dev/udmabuf` + `VK_EXT_external_memory_dma_buf`
    /// direct guest pool imports, or `None` if unavailable on this device.
    pub fn host_import_alignment(&self) -> Option<u64> {
        self.owner.logical.host_import_alignment
    }

    /// Export a page-aligned `F_SEAL_SHRINK`-sealed `memfd` slice via `/dev/udmabuf`
    /// and import the resulting `dma_buf` fd as one `VkDeviceMemory` BO.
    ///
    /// # Safety
    /// `memfd` must remain open and `[ptr, ptr + size)` (at `file_offset` within `memfd`)
    /// must stay mapped read-write and committed until `owner` drops after `vkFreeMemory`.
    pub unsafe fn import_host_memory(
        &self,
        memfd: i32,
        file_offset: u64,
        ptr: NonNull<u8>,
        size: u64,
        usage: vk::BufferUsageFlags,
        owner: Arc<dyn Any + Send + Sync>,
    ) -> Result<HostImportedMemory, vk::Result> {
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (memfd, file_offset, ptr, size, usage, owner);
            return Err(vk::Result::ERROR_EXTENSION_NOT_PRESENT);
        }
        #[cfg(target_os = "linux")]
        {
            let alignment = self
                .owner
                .logical
                .host_import_alignment
                .ok_or(vk::Result::ERROR_EXTENSION_NOT_PRESENT)?;
            let ext = self
                .owner
                .logical
                .external_memory_fd
                .as_ref()
                .ok_or(vk::Result::ERROR_EXTENSION_NOT_PRESENT)?;
            if size == 0
                || (ptr.as_ptr() as u64) & (alignment - 1) != 0
                || file_offset & (alignment - 1) != 0
                || size & (alignment - 1) != 0
            {
                return Err(vk::Result::ERROR_INVALID_EXTERNAL_HANDLE);
            }
            let mut external = vk::ExternalMemoryBufferCreateInfo::default()
                .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
            let buf_info = vk::BufferCreateInfo::default()
                .size(size)
                .usage(usage)
                .sharing_mode(vk::SharingMode::EXCLUSIVE)
                .push_next(&mut external);
            let req_info = vk::DeviceBufferMemoryRequirements::default().create_info(&buf_info);
            let mut reqs = vk::MemoryRequirements2::default();
            unsafe {
                self.device()
                    .get_device_buffer_memory_requirements(&req_info, &mut reqs);
            }
            if reqs.memory_requirements.size > size {
                return Err(vk::Result::ERROR_INVALID_EXTERNAL_HANDLE);
            }
            let exporter = crate::gpu::logical::dma_buf::SealedStorage::exporter()
                .map_err(|_| vk::Result::ERROR_EXTENSION_NOT_PRESENT)?;
            let dma_buf_fd = exporter
                .export_memfd_slice(memfd, file_offset, size)
                .map_err(|error| {
                    eprintln!(
                        "vk host import (udmabuf): UDMABUF_CREATE failed offset={file_offset:#x} size={size}: {error}"
                    );
                    if error.raw_os_error() == Some(libc::ENOMEM) {
                        vk::Result::ERROR_OUT_OF_HOST_MEMORY
                    } else {
                        vk::Result::ERROR_INVALID_EXTERNAL_HANDLE
                    }
                })?;
            unsafe {
                self.allocator().import_host_memory(
                    self.device(),
                    ext,
                    dma_buf_fd,
                    ptr,
                    size,
                    reqs.memory_requirements.memory_type_bits,
                    owner,
                    self.allocation_owner(),
                )
            }
        }
    }

    /// Create a sparse `vk::Buffer` for demand-backed `DMA_BUF` chunk binding.
    pub fn create_sparse_host_buffer(
        &self,
        size: u64,
        usage: vk::BufferUsageFlags,
    ) -> Result<vk::Buffer, vk::Result> {
        buffer::create_sparse_host_import_buffer(self.device(), size, usage)
    }

    /// Create a `vk::Buffer` bound at `memory_offset` within a shared [`HostImportedMemory`].
    /// Multiple pools inside one slab BO reuse the same `VkDeviceMemory`.
    pub fn bind_host_buffer(
        &self,
        memory: &HostImportedMemory,
        memory_offset: u64,
        size: u64,
        usage: vk::BufferUsageFlags,
    ) -> Result<vk::Buffer, vk::Result> {
        if size == 0 {
            return Err(vk::Result::ERROR_UNKNOWN);
        }
        let handle = buffer::create_host_import_buffer(self.device(), size, usage)?;
        let reqs = unsafe { self.device().get_buffer_memory_requirements(handle) };
        let fits = reqs.memory_type_bits & (1 << memory.memory_type) != 0
            && (reqs.alignment == 0 || memory_offset % reqs.alignment == 0)
            && memory_offset
                .checked_add(reqs.size)
                .is_some_and(|end| end <= memory.size);
        if !fits {
            unsafe { self.device().destroy_buffer(handle, None) };
            return Err(vk::Result::ERROR_INVALID_EXTERNAL_HANDLE);
        }
        if let Err(error) = unsafe {
            self.device()
                .bind_buffer_memory(handle, memory.memory, memory_offset)
        } {
            unsafe { self.device().destroy_buffer(handle, None) };
            return Err(error);
        }
        Ok(handle)
    }

    /// Import a single `memfd` slice via `/dev/udmabuf` and bind a `vk::Buffer` at offset 0.
    ///
    /// # Safety
    /// `memfd` must remain open and `[ptr, ptr + size)` must stay mapped read-write
    /// and committed until `owner` drops after `vkFreeMemory`.
    pub unsafe fn import_host_buffer(
        &self,
        memfd: i32,
        file_offset: u64,
        ptr: NonNull<u8>,
        size: u64,
        usage: vk::BufferUsageFlags,
        owner: Arc<dyn Any + Send + Sync>,
    ) -> Result<(vk::Buffer, HostImportedMemory), vk::Result> {
        let memory =
            unsafe { self.import_host_memory(memfd, file_offset, ptr, size, usage, owner) }?;
        let handle = self.bind_host_buffer(&memory, 0, size, usage)?;
        Ok((handle, memory))
    }

    pub fn graphics_descriptor_heap(&self) -> bool {
        self.graphics_heap().is_ok()
    }

    pub(super) fn graphics_heap(&self) -> Result<&Heap, crate::Error> {
        graphics_heap(&self.owner.logical).ok_or(crate::Error::Unsupported)
    }

    pub fn vertex_input(&self) -> Option<&ash::ext::vertex_input_dynamic_state::Device> {
        self.owner.logical.vertex_input.as_ref()
    }

    pub fn extended_dynamic_state2(&self) -> Option<&ash::ext::extended_dynamic_state2::Device> {
        self.owner.logical.extended_dynamic_state2.as_ref()
    }

    pub fn extended_dynamic_state3(&self) -> Option<&ash::ext::extended_dynamic_state3::Device> {
        self.owner.logical.extended_dynamic_state3.as_ref()
    }

    /// An immutable format fact on this enabled device, independent of widths.
    pub fn vertex_format_supported(&self, format: vk::Format) -> bool {
        self.owner
            .logical
            .formats
            .format(format)
            .buffer_features
            .contains(vk::FormatFeatureFlags::VERTEX_BUFFER)
    }

    pub fn device_memory_budget(&self) -> Option<[u64; 2]> {
        self.owner
            .logical
            .memory_budget
            .then(|| super::super::memory_budget::local(self.instance(), self.physical))
            .filter(|sample| sample[1] != 0)
    }
    /// One advisory sample for the upload, descriptor and recording owners.
    /// The first value is driver local usage/budget, the second host/cgroup
    /// available bytes. Missing sources stay unknown, not zero or unlimited.
    pub fn runtime_memory_headroom(&self) -> (Option<[u64; 2]>, Option<u64>) {
        self.owner.runtime_memory_headroom(self.physical)
    }

    /// The same advisory sample including the original host and cgroup limits.
    pub fn runtime_memory_capacity(
        &self,
    ) -> (Option<[u64; 2]>, Option<platform::memory::MemoryPressure>) {
        self.owner.runtime_memory_capacity(self.physical)
    }

    /// Spare bytes after the existing desktop GPU reserve and host capture
    /// reserve. This governs speculation only, never required work or
    /// physical allocation success.
    pub fn runtime_speculation_headroom(&self) -> Option<u64> {
        let (local, host) = self.runtime_memory_headroom();
        let local =
            local.map(|[used, budget]| budget.saturating_sub(budget / 5).saturating_sub(used));
        let host = host.map(|available| available.saturating_sub(2 << 30));
        match (local, host) {
            (Some(local), Some(host)) => Some(local.min(host)),
            (local, host) => local.or(host),
        }
    }

    /// Reclaim completed idle backing without waiting on a live allocator
    /// or physical submission. On a real required-allocation failure also
    /// release the completed image pool. Call outside destructor locks.
    pub fn reclaim_idle_storage(&self, images: bool) -> bool {
        let buffers = self.owner.reclaim_idle_buffers();
        let image_storage = images
            && self
                .owner
                .image_pool
                .try_lock()
                .ok()
                .is_some_and(|mut pool| pool.reclaim_idle(self.device()));
        buffers || image_storage
    }

    pub(super) fn pipeline_cache(&self) -> &crate::gpu::pipeline_cache::PipelineCache {
        &self.owner.logical.pipeline_cache
    }
    /// # Safety
    /// Commands and synchronization objects must belong to this device, and
    /// their caller must retain them through the submitted signal.
    pub unsafe fn submit(
        &self,
        infos: &[vk::SubmitInfo2<'_>],
        fence: vk::Fence,
        _timeline_value: u64,
    ) -> Result<(), vk::Result> {
        self.check().map_err(|_| vk::Result::ERROR_DEVICE_LOST)?;
        let _lock = self.queue_lock();
        unsafe { self.device().queue_submit2(self.queue(), infos, fence) }
    }
    /// # Safety
    /// Sparse bind operands, memory and fence must belong to this device and
    /// stay alive until `fence` signals.
    pub unsafe fn bind_sparse(
        &self,
        infos: &[vk::BindSparseInfo<'_>],
        fence: vk::Fence,
    ) -> Result<(), vk::Result> {
        self.check().map_err(|_| vk::Result::ERROR_DEVICE_LOST)?;
        let _lock = self.queue_lock();
        unsafe { self.device().queue_bind_sparse(self.queue(), infos, fence) }
    }
    /// Matches this loan to its renderer calibration and native queue events.
    pub fn trace_owner(&self) -> u64 {
        self.owner.owner
    }
    pub fn trace_clock(&self) {
        self.owner.trace_calibrate(self.physical);
    }
    pub(in crate::gpu::game) fn belongs_to(&self, renderer: &GameRenderer) -> bool {
        Arc::ptr_eq(&self.owner, &renderer.lifetime)
    }
    pub fn device(&self) -> &ash::Device {
        &self.owner.logical.device
    }

    pub fn allocator(&self) -> &crate::gpu::memory::DeviceAllocator {
        &self.owner.logical.allocator
    }

    pub fn allocation_owner(&self) -> Arc<dyn Send + Sync> {
        self.owner.clone()
    }

    pub fn instance(&self) -> &ash::Instance {
        self.owner.loaded.instance()
    }
    pub fn entry(&self) -> &ash::Entry {
        self.owner.loaded.entry()
    }
    pub fn family(&self) -> u32 {
        self.owner.logical.family
    }
    pub fn queue(&self) -> vk::Queue {
        self.owner.logical.queue
    }
    pub fn texture_compute_family(&self) -> Option<u32> {
        self.owner
            .logical
            .texture_compute
            .as_ref()
            .map(|q| q.family)
    }
    /// Qualify a buffer-to-optimal-image copy on the actual texture lane.
    pub fn texture_copy_format(
        &self,
        format: vk::Format,
        aspect: vk::ImageAspectFlags,
    ) -> Result<(), &'static str> {
        self.owner.logical.texture_copy_format(format, aspect)
    }

    /// Qualify the actual optimal-tiling view of a formatless storage image.
    pub fn formatless_storage_view_supported(
        &self,
        format: vk::Format,
        read: bool,
        write: bool,
    ) -> Result<(), &'static str> {
        use vk::FormatFeatureFlags2 as F;
        let logical = &self.owner.logical;
        let core = &logical.core_features;
        if read && core.shader_storage_image_read_without_format == 0 {
            return Err("storage image read without format is not enabled");
        }
        if write && core.shader_storage_image_write_without_format == 0 {
            return Err("storage image write without format is not enabled");
        }
        let flags = logical.formats.optimal_features2(format);
        if read && !flags.contains(F::STORAGE_READ_WITHOUT_FORMAT) {
            return Err("optimal view format does not support storage read without format");
        }
        if write && !flags.contains(F::STORAGE_WRITE_WITHOUT_FORMAT) {
            return Err("optimal view format does not support storage write without format");
        }
        Ok(())
    }

    /// Submit private texture work on the enabled compute queue, or its
    /// graphics fallback. Queue external synchronization belongs here.
    ///
    /// # Safety
    /// Commands must match this lane's family; retain all operands and
    /// synchronization objects through physical completion.
    pub unsafe fn submit_texture(&self, infos: &[vk::SubmitInfo2<'_>]) -> Result<(), vk::Result> {
        self.check().map_err(|_| vk::Result::ERROR_DEVICE_LOST)?;
        let device = self.device();
        if let Some(lane) = &self.owner.logical.texture_compute {
            let _guard = lane.access.lock().unwrap_or_else(|p| p.into_inner());
            unsafe { device.queue_submit2(lane.queue, infos, vk::Fence::null()) }
        } else {
            let _guard = self.queue_lock();
            unsafe { device.queue_submit2(self.queue(), infos, vk::Fence::null()) }
        }
    }
    /// # Safety
    /// Only call at lane shutdown; all queued allocations must still be owned.
    pub unsafe fn drain_texture_queue(&self) -> Result<(), vk::Result> {
        if let Some(lane) = &self.owner.logical.texture_compute {
            let _guard = lane.access.lock().unwrap_or_else(|p| p.into_inner());
            unsafe { self.device().queue_wait_idle(lane.queue) }
        } else {
            // The NVN Device already drains graphics on shutdown.
            Ok(())
        }
    }
    pub fn queue_lock(&self) -> MutexGuard<'_, ()> {
        self.owner
            .logical
            .queue_access
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }
    pub fn check(&self) -> Result<(), crate::Error> {
        self.owner.check_device_faults()
    }
    pub fn check_strict(&self) -> Result<(), crate::Error> {
        self.owner.check_device_faults_strict()
    }
    #[inline]
    pub fn check_fast(&self) -> Result<(), crate::Error> {
        self.owner.check_device_faults_fast()
    }
    #[inline]
    pub fn is_faulted(&self) -> bool {
        self.owner.is_faulted()
    }
}
