use crate::GpuCaps;
use ash::vk;
use std::sync::Arc;
mod preflight;
mod tape_reclaim;
pub(crate) mod work;
pub(crate) struct Context {
    headroom: Option<preflight::Guard>,
    pub work: Arc<work::WorkProgress>,
    // Drop idle native recording pages before the retained Vulkan device.
    pub programs: crate::program::storage::Storage,
    pub(crate) color_pipelines: crate::color_clear::Cache,
    pub(crate) stencil_pipelines: crate::pipeline::StencilCache,
    pub tape_commands: Arc<crate::program::tapes::CommandRecycler>,
    pub tape_retirement: std::sync::OnceLock<std::sync::Weak<crate::program::tapes::Cache>>,
    pub owner_retirement: std::sync::OnceLock<std::sync::Weak<crate::retirement::Progress>>,
    pub upload_arenas: crate::upload_arena::Registry,
    pub artifacts: std::sync::OnceLock<native_vk::graphics::DeviceArtifacts>,
    pub heap_plans: crate::descriptor::HeapPlans,
    pub launch_cache: std::sync::OnceLock<std::sync::Weak<crate::execute::plan::Cache>>,
    pub generated: Option<crate::generated::Engine>,
    pub mesh: Option<ash::ext::mesh_shader::Device>,
    pub timestamps: Option<crate::timestamp::Support>,
    pub vk: ash::Device,
    pub queue: vk::Queue,
    pub family: u32,
    pub heaps: vk::PhysicalDeviceMemoryProperties,
    pub name: String,
    pub caps: GpuCaps,
    pub physical: vk::PhysicalDevice,
    pub instance: ash::Instance,
    pub renderer: native_vk::graphics::RetainedDevice,
}

impl Context {
    pub fn on_renderer(renderer: &native_vk::GameRenderer) -> Arc<Self> {
        let lease = renderer.retained_device();
        let instance = lease.instance().clone();
        let vk = lease.device().clone();
        Arc::new(Self {
            headroom: preflight::Guard::enabled(),
            work: Default::default(),
            programs: Default::default(),
            color_pipelines: Default::default(),
            stencil_pipelines: Default::default(),
            tape_commands: Default::default(),
            tape_retirement: Default::default(),
            owner_retirement: Default::default(),
            upload_arenas: Default::default(),
            artifacts: Default::default(),
            heap_plans: Default::default(),
            launch_cache: Default::default(),
            generated: crate::generated::Engine::load(&lease),
            timestamps: crate::timestamp::Support::load(
                lease.entry(),
                &instance,
                lease.physical,
                &vk,
                &lease.caps,
            ),
            mesh: lease
                .caps
                .mesh_shader
                .then(|| ash::ext::mesh_shader::Device::new(&instance, &vk)),
            vk,
            instance,
            physical: lease.physical,
            name: lease.name.clone(),
            caps: lease.caps.clone(),
            queue: lease.queue(),
            family: lease.family(),
            heaps: lease.heaps,
            renderer: lease,
        })
    }
}
