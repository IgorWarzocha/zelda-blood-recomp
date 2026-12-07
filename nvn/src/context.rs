use crate::GpuCaps;
use ash::vk;
use std::sync::Arc;
mod tape_reclaim {
    //! Restart a required allocation after physical reclamation, at its owner
    //! boundary rather than inside allocator, query-page or resource locks.
    use super::Context;
    use crate::Error;
    use ash::vk;
    use std::sync::Weak;

    impl Context {
        /// A reclaim hint is not a memory reservation. Drop arena-owned idle
        /// backing across the device before retrying the actual allocator.
        pub(crate) fn reclaim_idle_capacity(&self, role: &'static str, images: bool) -> bool {
            let (arena_pages, arena_bytes) = self.upload_arenas.reclaim_idle();
            // On advisory upload-growth checks keep a warm floor of 16 ready 1 MiB
            // publication slabs so slab reuse does not collapse to 0%. On hard OOM
            // (`images == true`) reclaim everything idle.
            let keep_ready_slabs = if images { 0 } else { 16 };
            let (pub_slabs, pub_bytes) = self.publication_pools.reclaim_idle(keep_ready_slabs);
            let pages = arena_pages + pub_slabs;
            let bytes = arena_bytes + pub_bytes;
            let renderer = self.renderer.reclaim_idle_storage(images);
            if pages != 0 || renderer {
                platform::frame_trace::event(
                    "nvn_upload_pressure",
                    format_args!(
                        "edge=shared-reclaim role={role} idle_pages_released={pages} idle_buffer_bytes={bytes} renderer_reclaimed={renderer}"
                    ),
                );
                true
            } else {
                false
            }
        }

        /// The operation owns only fresh, unsubmitted products. On failure it
        /// must unwind every lock that a tape destructor can need before retry.
        pub(crate) fn allocate_required<T>(
            &self,
            role: &'static str,
            mut allocate: impl FnMut() -> Result<T, Error>,
        ) -> Result<T, Error> {
            let mut result = allocate();
            if !oom(&result) {
                return result;
            }
            if self.reclaim_idle_capacity(role, true) {
                result = allocate();
            }
            if !oom(&result) {
                return result;
            }
            let begin = platform::frame_trace::now_ns();
            let mut owner_retries = 0;
            // Already-completed sources and detached tape owners can release
            // storage without evicting another native product. Bound this retry
            // by the FIFO prefix present at the real allocation failure.
            if let Some(progress) = self.owner_retirement.get().and_then(Weak::upgrade)
                && let Some(mut ticket) = progress.ticket()?
            {
                while oom(&result) && progress.wait_step(&mut ticket)? {
                    owner_retries += 1;
                    result = allocate();
                    if oom(&result) && self.reclaim_idle_capacity(role, true) {
                        result = allocate();
                    }
                }
            }
            if owner_retries != 0 {
                platform::frame_trace::event(
                    "nvn_tape_reclaim_allocation",
                    format_args!(
                        "role={role} retries=0 owner_retries={owner_retries} success={} begin_ns={begin} end_ns={}",
                        result.is_ok(),
                        platform::frame_trace::now_ns(),
                    ),
                );
            }
            result
        }
    }

    fn oom<T>(result: &Result<T, Error>) -> bool {
        matches!(
            result,
            Err(Error::Vulkan(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY))
        )
    }
}
pub(crate) mod work {
    //! Device-owner totals for the HUD. Sampling adds no Vulkan calls or waits.
    use std::sync::atomic::{AtomicU64, Ordering};

    #[derive(Default)]
    pub(crate) struct WorkProgress {
        pub(crate) ops: AtomicU64,
        pub(crate) programs: AtomicU64,
        pub(crate) submitted: AtomicU64,
    }

    pub struct WorkSnapshot {
        pub ops: u64,
        pub programs: u64,
        pub submitted: u64,
        pub completed: u64,
    }

    impl WorkProgress {
        /// Cumulative sealed operations and submitted programs (including reuse), plus NVN
        /// timeline points. Completion is the latest observed physical lower bound,
        /// not GPU busy time; host-only redraws do not signal this timeline.
        pub fn snapshot(&self, completed: u64) -> WorkSnapshot {
            WorkSnapshot {
                ops: self.ops.load(Ordering::Relaxed),
                programs: self.programs.load(Ordering::Relaxed),
                submitted: self.submitted.load(Ordering::Relaxed).max(completed),
                completed,
            }
        }
    }
}
pub(crate) struct Context {
    pub work: Arc<work::WorkProgress>,
    // Drop idle native recording pages before the retained Vulkan device.
    pub programs: crate::program::storage::Storage,
    pub(crate) color_pipelines: crate::color_clear::Cache,
    pub(crate) stencil_pipelines: crate::pipeline::StencilCache,
    pub(crate) gpl: crate::pipeline::gpl::GplCache,
    pub owner_retirement: std::sync::OnceLock<std::sync::Weak<crate::retirement::Progress>>,
    pub upload_arenas: crate::upload_arena::Registry,
    pub publication_pools: crate::publication::Registry,
    pub artifacts: std::sync::OnceLock<native_vk::graphics::DeviceArtifacts>,
    pub heap_plans: crate::descriptor::HeapPlans,
    pub launch_cache: std::sync::OnceLock<std::sync::Weak<crate::execute::plan::Cache>>,
    pub new_images: std::sync::Mutex<Vec<std::sync::Weak<crate::surface::Image>>>,
    pub pending_direct_seeds: std::sync::Mutex<Vec<std::sync::Weak<crate::surface::Image>>>,
    pub mesh: Option<ash::ext::mesh_shader::Device>,
    pub timestamps: Option<crate::timestamp::Support>,
    pub vk: ash::Device,
    pub queue: vk::Queue,
    pub family: u32,
    pub heaps: vk::PhysicalDeviceMemoryProperties,
    pub name: String,
    pub is_radv: bool,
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
        let mut driver = vk::PhysicalDeviceDriverProperties::default();
        let mut props2 = vk::PhysicalDeviceProperties2::default().push_next(&mut driver);
        unsafe { instance.get_physical_device_properties2(lease.physical, &mut props2) };
        let is_radv = driver.driver_id == vk::DriverId::MESA_RADV;
        Arc::new(Self {
            work: Default::default(),
            programs: Default::default(),
            color_pipelines: Default::default(),
            stencil_pipelines: Default::default(),
            gpl: Default::default(),
            owner_retirement: Default::default(),
            upload_arenas: Default::default(),
            publication_pools: Default::default(),
            artifacts: Default::default(),
            heap_plans: Default::default(),
            launch_cache: Default::default(),
            new_images: Default::default(),
            pending_direct_seeds: Default::default(),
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
            is_radv,
            caps: lease.caps.clone(),
            queue: lease.queue(),
            family: lease.family(),
            heaps: lease.heaps,
            renderer: lease,
        })
    }

    pub(crate) fn push_new_image(&self, surface: &crate::Surface) {
        self.new_images
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(Arc::downgrade(&surface.0));
    }

    pub(crate) fn take_new_images(&self) -> Vec<std::sync::Weak<crate::surface::Image>> {
        std::mem::take(&mut *self.new_images.lock().unwrap_or_else(|p| p.into_inner()))
    }

    pub(crate) fn new_images_is_empty(&self) -> bool {
        self.new_images
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_empty()
    }

    pub(crate) fn push_direct_seed(&self, surface: &crate::Surface) {
        self.pending_direct_seeds
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(Arc::downgrade(&surface.0));
    }

    pub(crate) fn take_direct_seeds(&self) -> Vec<crate::Surface> {
        let pending = std::mem::take(
            &mut *self
                .pending_direct_seeds
                .lock()
                .unwrap_or_else(|p| p.into_inner()),
        );
        pending
            .into_iter()
            .filter_map(|w| w.upgrade().map(crate::Surface))
            .filter(|s| s.pending_seed().is_some())
            .collect()
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        self.gpl.destroy(&self.vk);
    }
}
