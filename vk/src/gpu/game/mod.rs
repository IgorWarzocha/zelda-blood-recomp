//! Persistent guest compute resources on the selected discrete RADV device.
//! There is no embedded shader, synthetic output, or owned desktop window.
mod buffer_pool;
mod buffer_publication;
mod buffer_readback;
mod buffer_transfer;
mod memory_budget;
mod recording;
mod snapshot;
mod submission;
pub use buffer_publication::{BufferPublication, BufferUpload};
pub use buffer_readback::{
    BufferReadback, BufferReadbackCookie, BufferReadbackCookieFacts, BufferReadbackEvidence,
    BufferReadbackSourceFacts, BufferReadbackTicket, RecordedBufferReadback,
};
pub use recording::{Recorded, SubmittedBatch};
pub use submission::{Completed, CompletionWaiter, Submitted};
mod counter;
pub use counter::{
    CounterClock, CounterCommand, CounterResult, RecordedCounters, SubmittedCounters,
};
mod dependencies;
mod dispatch;
mod native;
pub use native::{
    NATIVE_ROOT_BYTES, NativeBufferUse, NativeCapabilities, NativeComputePreparation,
    NativePipelineOptions, NativeRoots,
};
mod frame_timing;
pub mod graphics;
mod operation_profile;
mod pipeline;
mod pipeline_preparation;
mod present;
pub use present::{PresentOutcome, PresentUnavailable};

use super::{adapter, buffer::Buffer, fence::Timeline, instance::Loaded, logical::Logical};
use crate::Error;
use ash::vk;
use ash::vk::Handle;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComputeBindingKind {
    Uniform,
    Storage,
}

#[derive(Clone, Copy, Debug)]
pub struct ComputeBinding {
    pub binding: u32,
    pub kind: ComputeBindingKind,
    pub count: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct BufferBinding {
    pub binding: u32,
    pub element: u32,
    pub buffer: u64,
    pub offset: u64,
    pub size: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct ComputeCaps {
    pub float64: bool,
    pub storage_alignment: u32,
    pub subgroup_size: u32,
    pub gather_bits: u32,
    /// Zero means the native matrix contract is unavailable.
    pub matrix_max_shared_memory: u32,
}

#[derive(Clone, Debug)]
pub struct PresentOverlay {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PresentTimings {
    pub acquire_ns: u64,
    /// Host time spent waiting for physical completion, not GPU busy time.
    /// Async submission leaves this zero for the completion owner to fill.
    pub gpu_ns: u64,
    pub present_ns: u64,
    pub replay_ns: u64,
    /// Driver estimates for this process's device-local heaps, not residency.
    /// None when VK_EXT_memory_budget is unavailable.
    pub vram_usage_budget: Option<[u64; 2]>,
    /// Filled by the NVN executor, not by host presentation itself.
    pub native_pipelines: Option<[u64; 2]>,
    pub preparation_capture_only: bool,
    /// Completed GPU timeline span of guest work, not GPU busy time.
    pub gpu_frame_ns: Option<u64>,
}

pub struct GameRenderer {
    loaded: Arc<Loaded>,
    adapter: adapter::Adapter,
    logical: Arc<Logical>,
    timeline: Arc<Timeline>,
    memory_budget: memory_budget::Samples,
    lifetime: Arc<submission::DeviceLifetime>,
    buffers: HashMap<u64, Buffer>,
    buffer_publications: HashMap<u64, Arc<dyn BufferPublication>>,
    programs: HashMap<u64, pipeline::Program>,
    graphics: graphics::Graphics,
    surface: vk::SurfaceKHR,
    counters: counter::Counters,
    counter_actions: Vec<counter::RecordedAction>,
    operation_profile: Option<operation_profile::Profile>,
    frame_timing: frame_timing::Timer,
    preparation_workers: usize,
    submissions: submission::Submissions,
    dependencies: dependencies::Dependencies,
}

impl GameRenderer {
    /// Creates only a device. Presentation must consume the host's existing
    /// SDL window, not launch another event loop or draw an invented frame.
    pub fn open() -> Result<Self, Error> {
        Self::open_with_surface(&[], |_| 0)
    }

    /// The host retains its SDL window until this renderer is dropped. The
    /// callback creates the surface on SDL's video thread using this instance.
    pub fn open_with_surface(
        required_extensions: &[&str],
        create_surface: impl FnOnce(u64) -> u64,
    ) -> Result<Self, Error> {
        Self::open_with_surface_cache(required_extensions, create_surface, None)
    }

    /// Persist driver pipeline compilation data under the caller's profile.
    /// This does not recreate pipelines or prewarm unseen graphics state.
    pub fn open_with_surface_cache(
        required_extensions: &[&str],
        create_surface: impl FnOnce(u64) -> u64,
        cache_directory: Option<&std::path::Path>,
    ) -> Result<Self, Error> {
        let loaded = Loaded::open_extensions(required_extensions)?;
        let surface = vk::SurfaceKHR::from_raw(create_surface(loaded.instance().handle().as_raw()));
        if surface == vk::SurfaceKHR::null() && !required_extensions.is_empty() {
            loaded.destroy();
            return Err(Error::Surface);
        }
        let adapter = match adapter::select(&loaded, surface) {
            Ok(adapter) => adapter,
            Err(error) => {
                loaded.destroy_surface(surface);
                loaded.destroy();
                return Err(error);
            }
        };
        let operation_profile = match operation_profile::Profile::open(&loaded, &adapter) {
            Ok(profile) => profile,
            Err(error) => {
                loaded.destroy_surface(surface);
                loaded.destroy();
                return Err(error);
            }
        };
        let logical = match Logical::open(&loaded, &adapter, cache_directory) {
            Ok(logical) => logical,
            Err(error) => {
                loaded.destroy_surface(surface);
                loaded.destroy();
                return Err(error);
            }
        };
        let timeline = match Timeline::create(&logical.device) {
            Ok(timeline) => timeline,
            Err(error) => {
                logical.destroy();
                loaded.destroy_surface(surface);
                loaded.destroy();
                return Err(error);
            }
        };
        let frame_timing = frame_timing::Timer::open(&loaded, &adapter);
        let loaded = Arc::new(loaded);
        let logical = Arc::new(logical);
        let timeline = Arc::new(timeline);
        let lifetime = Arc::new(submission::DeviceLifetime::new(
            loaded.clone(),
            logical.clone(),
            timeline.clone(),
            surface,
        ));
        Ok(Self {
            loaded,
            adapter,
            logical,
            timeline,
            memory_budget: Default::default(),
            lifetime,
            buffers: HashMap::new(),
            buffer_publications: HashMap::new(),
            programs: HashMap::new(),
            graphics: graphics::Graphics::default(),
            surface,
            counters: Default::default(),
            counter_actions: Vec::new(),
            operation_profile,
            frame_timing,
            preparation_workers: 12,
            submissions: Default::default(),
            dependencies: Default::default(),
        })
    }

    pub fn device_name(&self) -> &str {
        &self.adapter.name
    }
    pub fn supports_provoking_last(&self) -> bool {
        self.logical.provoking_last
    }
    pub fn supports_mesh(&self) -> bool {
        self.logical.mesh.is_some()
    }
    pub fn supports_task(&self) -> bool {
        self.logical.task
    }
    pub(crate) fn supports_view_2d(&self) -> bool {
        self.logical.view_2d
    }
    pub(crate) fn wait_idle(&self) -> Result<(), Error> {
        if self.submissions.recording.is_some() {
            return Err(Error::Phase);
        }
        unsafe { self.logical.device.device_wait_idle() }.map_err(|_| {
            self.lifetime
                .faulted
                .store(true, std::sync::atomic::Ordering::Release);
            Error::Fence
        })
    }

    /// Order a typed NVN engine transition on the shared hardware queue.
    pub fn synchronize_engines(&mut self) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let command = self.begin_graphics()?;
        graphics::command::memory_barrier(&self.logical.device, command);
        self.finish_graphics()
    }

    pub fn compute_caps(&self) -> ComputeCaps {
        let mut subgroup = vk::PhysicalDeviceSubgroupProperties::default();
        let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut subgroup);
        unsafe {
            self.loaded
                .instance()
                .get_physical_device_properties2(self.adapter.physical, &mut properties)
        };
        let limits = properties.properties.limits;
        let features = unsafe {
            self.loaded
                .instance()
                .get_physical_device_features(self.adapter.physical)
        };
        ComputeCaps {
            float64: features.shader_float64 != 0,
            storage_alignment: limits.min_storage_buffer_offset_alignment as u32,
            subgroup_size: subgroup.subgroup_size,
            gather_bits: limits.sub_texel_precision_bits,
            matrix_max_shared_memory: if self.logical.cooperative_matrix {
                limits.max_compute_shared_memory_size
            } else {
                0
            },
        }
    }

    pub fn create_buffer(&mut self, id: u64, size: u64) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if size == 0 || self.buffers.contains_key(&id) {
            return Err(Error::Memory);
        }
        let buffer = self.pooled_buffer(buffer_pool::Kind::Device, size)?;
        self.buffers.insert(id, buffer);
        Ok(())
    }

    /// Required physical host-page alignment, absent when importing is unavailable.
    pub fn host_import_alignment(&self) -> Option<u64> {
        self.logical.host_import_alignment
    }

    /// Physical loads share descriptor ownership and submission lifetime.
    pub fn buffer_device_address_supported(&self) -> bool {
        self.logical.buffer_device_address
    }

    /// Explicit sampled-null bindings require the real Vulkan capability.
    pub fn native_bindless_supported(&self) -> bool {
        self.logical.native_bindless && self.logical.null_descriptor
    }

    pub fn native_sampled_descriptor_limit(&self) -> u32 {
        let limits = unsafe {
            self.loaded
                .instance()
                .get_physical_device_properties(self.adapter.physical)
        }
        .limits;
        limits
            .max_per_stage_descriptor_sampled_images
            .min(limits.max_per_stage_descriptor_samplers)
            .min(limits.max_descriptor_set_sampled_images)
            .min(limits.max_descriptor_set_samplers)
    }

    pub fn retain_until_complete<T: Send + 'static>(&mut self, value: T) {
        self.defer_release(move |_| drop(value));
    }

    pub fn null_image_descriptor_supported(&self) -> bool {
        self.logical.null_descriptor
    }

    pub fn buffer_device_address(&self, id: u64, offset: u64, size: u64) -> Result<u64, Error> {
        if self.is_faulted() || !self.logical.buffer_device_address {
            return Err(Error::Unsupported);
        }
        let buffer = self.buffers.get(&id).ok_or(Error::Missing)?;
        if size == 0 || offset.checked_add(size).is_none_or(|end| end > buffer.size) {
            return Err(Error::Memory);
        }
        let info = vk::BufferDeviceAddressInfo::default().buffer(buffer.buffer);
        let address = unsafe { self.logical.device.get_buffer_device_address(&info) };
        if address == 0 {
            return Err(Error::Memory);
        }
        address.checked_add(offset).ok_or(Error::Memory)
    }

    /// Imports pinned writable host pages without copying or reinitializing them.
    pub fn import_host_buffer(
        &mut self,
        id: u64,
        range: memory::PinnedHostRange,
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if self.buffers.contains_key(&id) {
            return Err(Error::Memory);
        }
        let host = self
            .logical
            .host_import
            .as_ref()
            .ok_or(Error::Unsupported)?;
        let alignment = self.host_import_alignment().ok_or(Error::Unsupported)?;
        let buffer = Buffer::import_host(
            &self.logical.device,
            host,
            &self.adapter.memory,
            alignment,
            range,
            vk::BufferUsageFlags::UNIFORM_BUFFER
                | vk::BufferUsageFlags::UNIFORM_TEXEL_BUFFER
                | vk::BufferUsageFlags::STORAGE_TEXEL_BUFFER
                | vk::BufferUsageFlags::STORAGE_BUFFER
                | vk::BufferUsageFlags::TRANSFER_SRC
                | vk::BufferUsageFlags::TRANSFER_DST
                | vk::BufferUsageFlags::INDIRECT_BUFFER
                | vk::BufferUsageFlags::VERTEX_BUFFER
                | vk::BufferUsageFlags::INDEX_BUFFER
                | if self.logical.buffer_device_address {
                    vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS
                } else {
                    vk::BufferUsageFlags::empty()
                },
        )?;
        self.buffers.insert(id, buffer);
        Ok(())
    }

    pub fn upload(&mut self, id: u64, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let target = self.buffers.get(&id).ok_or(Error::Missing)?;
        if offset
            .checked_add(bytes.len() as u64)
            .is_none_or(|end| end > target.size)
        {
            return Err(Error::Memory);
        }
        if bytes.is_empty() {
            return Ok(());
        }
        // VkBufferCopy is byte-granular. Unlike vkCmdUpdateBuffer or image
        // copies, partial words and allocation tails need no CPU wait.
        let target = target.buffer;
        let staging = self.pooled_buffer(buffer_pool::Kind::Upload, bytes.len() as u64)?;
        let result = (|| {
            staging.upload(&self.logical.device, 0, bytes)?;
            let command = self.begin_graphics()?;
            graphics::command::memory_barrier(&self.logical.device, command);
            unsafe {
                self.logical.device.cmd_copy_buffer(
                    command,
                    staging.buffer,
                    target,
                    &[vk::BufferCopy::default()
                        .dst_offset(offset)
                        .size(bytes.len() as u64)],
                )
            };
            graphics::command::memory_barrier(&self.logical.device, command);
            self.finish_graphics()
        })();
        self.defer_buffer_recycle(buffer_pool::Kind::Upload, staging);
        if result.is_ok() {
            self.note_buffer_ranges([(id, offset, bytes.len() as u64)])?;
        }
        result
    }

    /// An explicit CPU byte consumer copies through download staging and
    /// waits for the prefix containing that immutable copy.
    pub fn download(&mut self, id: u64) -> Result<Vec<u8>, Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let size = self.buffers.get(&id).ok_or(Error::Missing)?.size;
        self.download_buffer_range(id, 0, size)
    }

    /// Read the written storage span through coherent, preferably cached staging.
    pub fn download_range(&mut self, id: u64, offset: u64, size: u64) -> Result<Vec<u8>, Error> {
        self.download_buffer_range(id, offset, size)
    }

    pub fn destroy_buffer(&mut self, id: u64) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if self.has_texel_buffer_views(id) {
            return Err(Error::Phase);
        }
        let buffer = self.buffers.remove(&id).ok_or(Error::Missing)?;
        self.dependencies
            .forget(dependencies::Resource::Buffer(buffer.buffer));
        let kind = if buffer.is_snapshot() {
            buffer_pool::Kind::Snapshot
        } else {
            buffer_pool::Kind::Device
        };
        let source = self.buffer_publications.remove(&id);
        self.forget_buffer_use(id);
        let lifetime = self.lifetime.clone();
        self.defer_release(move |_| {
            lifetime.recycle_buffer(kind, buffer);
            drop(source);
        });
        Ok(())
    }

    pub fn install_compute(
        &mut self,
        id: u64,
        spirv: &[u32],
        bindings: &[ComputeBinding],
    ) -> Result<(), Error> {
        let bindings: Vec<_> = bindings
            .iter()
            .map(|binding| graphics::DescriptorBinding {
                binding: binding.binding,
                count: binding.count,
                stages: vk::ShaderStageFlags::COMPUTE,
                kind: match binding.kind {
                    ComputeBindingKind::Uniform => vk::DescriptorType::UNIFORM_BUFFER,
                    ComputeBindingKind::Storage => vk::DescriptorType::STORAGE_BUFFER,
                },
            })
            .collect();
        self.install_compute_resources(id, spirv, &bindings)
    }

    pub fn install_compute_resources(
        &mut self,
        id: u64,
        spirv: &[u32],
        bindings: &[graphics::DescriptorBinding],
    ) -> Result<(), Error> {
        self.install_compute_resources_inner(id, spirv, bindings, false)
    }

    /// Only matrix-using shaders require full 32-lane subgroups. Advertising
    /// the translator capability must not restrict ordinary compute shapes.
    pub fn validate_cooperative_compute(&self, local_size: [u32; 3]) -> Result<(), Error> {
        if !self.logical.cooperative_matrix
            || local_size[0] == 0
            || local_size[0] % 32 != 0
            || local_size[1] == 0
            || local_size[2] == 0
        {
            return Err(Error::Unsupported);
        }
        let mut subgroup = vk::PhysicalDeviceSubgroupSizeControlProperties::default();
        let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut subgroup);
        unsafe {
            self.loaded
                .instance()
                .get_physical_device_properties2(self.adapter.physical, &mut properties)
        };
        let limits = properties.properties.limits;
        let invocations = local_size
            .into_iter()
            .try_fold(1u32, u32::checked_mul)
            .ok_or(Error::Unsupported)?;
        if invocations > limits.max_compute_work_group_invocations
            || invocations / 32 > subgroup.max_compute_workgroup_subgroups
            || local_size
                .iter()
                .zip(limits.max_compute_work_group_size)
                .any(|(&n, max)| n > max)
        {
            return Err(Error::Unsupported);
        }
        Ok(())
    }

    pub fn install_cooperative_compute_resources(
        &mut self,
        id: u64,
        spirv: &[u32],
        bindings: &[graphics::DescriptorBinding],
        local_size: [u32; 3],
    ) -> Result<(), Error> {
        self.validate_cooperative_compute(local_size)?;
        self.install_compute_resources_inner(id, spirv, bindings, true)
    }

    fn install_compute_resources_inner(
        &mut self,
        id: u64,
        spirv: &[u32],
        bindings: &[graphics::DescriptorBinding],
        cooperative_matrix: bool,
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if self.programs.contains_key(&id) {
            return Err(Error::Phase);
        }
        let program = pipeline::Program::create(
            &self.logical.device,
            &self.logical.pipeline_cache,
            spirv,
            bindings,
            self.logical.cooperative_matrix,
            cooperative_matrix,
        )?;
        self.programs.insert(id, program);
        Ok(())
    }
}

impl Drop for GameRenderer {
    fn drop(&mut self) {
        if unsafe { self.logical.device.device_wait_idle() }.is_err() {
            // In particular, imported host pages cannot be unpinned on a
            // failed idle. Leak their owning resources rather than free DMA.
            std::mem::forget(std::mem::take(&mut self.buffers));
            std::mem::forget(std::mem::take(&mut self.buffer_publications));
            std::mem::forget(std::mem::take(&mut self.submissions));
            return;
        }
        self.lifetime
            .idle_proven
            .store(true, std::sync::atomic::Ordering::Release);
        self.destroy_submissions();
        self.frame_timing.destroy(&self.logical.device);
        self.counters.destroy(&self.logical.device);
        self.graphics.destroy(&self.logical.device);
        for (_, program) in self.programs.drain() {
            program.destroy(&self.logical.device);
        }
        for (_, buffer) in self.buffers.drain() {
            buffer.destroy(&self.logical.device);
        }
        self.lifetime.destroy_surface();
        // Device/instance/timeline outlive independent completion/readback
        // handles. Their shared owner performs final teardown.
    }
}
