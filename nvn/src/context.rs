use ash::vk;
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
mod tape_reclaim {
    //! Restart a required allocation after physical reclamation.
    use super::Context;
    use crate::Error;
    use ash::vk;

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
pub(crate) struct SparseBindSync {
    semaphore: OnceLock<vk::Semaphore>,
    serial: AtomicU64,
    submit_lock: Mutex<()>,
}

impl Default for SparseBindSync {
    fn default() -> Self {
        Self {
            semaphore: OnceLock::new(),
            serial: AtomicU64::new(0),
            submit_lock: Mutex::new(()),
        }
    }
}

impl SparseBindSync {
    /// Submit sparse buffer bindings asynchronously, signaling the shared
    /// timeline semaphore so later queue submissions order via GPU waits
    /// instead of stalling the CPU behind in-flight graphics batches.
    pub(crate) fn submit_buffer_binds(
        &self,
        ctx: &Context,
        buffer: vk::Buffer,
        binds: &[vk::SparseMemoryBind],
        prior_reader: Option<(vk::Semaphore, u64)>,
    ) -> Result<u64, crate::Error> {
        if binds.is_empty() {
            return Ok(0);
        }
        let _guard = self.submit_lock.lock().unwrap_or_else(|p| p.into_inner());
        let sem = if let Some(&sem) = self.semaphore.get() {
            sem
        } else {
            let mut kind =
                vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
            let sem = unsafe {
                ctx.vk.create_semaphore(
                    &vk::SemaphoreCreateInfo::default().push_next(&mut kind),
                    None,
                )
            }?;
            let _ = self.semaphore.set(sem);
            sem
        };
        // Sparse batches can finish out of order. Both submission lanes and
        // destruction consume a single cumulative receipt, so chain the binds
        // themselves, not just the signal values. In particular, a real PTE
        // slab must replace the initial zero binding, never the reverse.
        let previous = self.serial.load(Ordering::Relaxed);
        let next = previous
            .checked_add(1)
            .ok_or(crate::Error::Invalid("sparse bind timeline exhausted"))?;
        let mut waits = [sem; 2];
        let mut values = [previous; 2];
        let mut count = usize::from(previous != 0);
        if let Some((reader, value)) = prior_reader {
            waits[count] = reader;
            values[count] = value;
            count += 1;
        }
        let buf_bind = [vk::SparseBufferMemoryBindInfo::default()
            .buffer(buffer)
            .binds(binds)];
        let signal_sems = [sem];
        let signal_values = [next];
        let mut timeline_info = vk::TimelineSemaphoreSubmitInfo::default()
            .wait_semaphore_values(&values[..count])
            .signal_semaphore_values(&signal_values);
        let info = [vk::BindSparseInfo::default()
            .wait_semaphores(&waits[..count])
            .buffer_binds(&buf_bind)
            .signal_semaphores(&signal_sems)
            .push_next(&mut timeline_info)];
        unsafe {
            ctx.renderer.bind_sparse(&info, vk::Fence::null())?;
        }
        self.serial.store(next, Ordering::Release);
        Ok(next)
    }

    pub(crate) fn latest(&self) -> Option<(vk::Semaphore, u64)> {
        let value = self.serial.load(Ordering::Acquire);
        (value != 0).then(|| {
            (
                *self
                    .semaphore
                    .get()
                    .expect("sparse bind semaphore initialized before serial"),
                value,
            )
        })
    }

    /// Host-wait for `value` before destroying a sparse buffer or its bound
    /// `vk::DeviceMemory` allocations.
    pub(crate) fn wait(&self, ctx: &Context, value: u64) {
        if value == 0 {
            return;
        }
        let Some(&sem) = self.semaphore.get() else {
            return;
        };
        let sems = [sem];
        let values = [value];
        let info = vk::SemaphoreWaitInfo::default()
            .semaphores(&sems)
            .values(&values);
        let _ = unsafe { ctx.vk.wait_semaphores(&info, u64::MAX) };
    }

    fn destroy(&mut self, vk: &ash::Device) {
        if let Some(&sem) = self.semaphore.get() {
            unsafe { vk.destroy_semaphore(sem, None) };
        }
    }
}

pub(crate) struct Context {
    pub work: Arc<work::WorkProgress>,
    pub(crate) sparse_bind: SparseBindSync,
    pub(crate) color_pipelines: crate::color_clear::Cache,
    pub(crate) stencil_pipelines: crate::pipeline::StencilCache,
    pub(crate) gpl: crate::pipeline::gpl::GplCache,
    pub upload_arenas: crate::upload_arena::Registry,
    pub publication_pools: crate::publication::Registry,
    pub artifacts: std::sync::OnceLock<native_vk::graphics::DeviceArtifacts>,
    pub heap_plans: crate::descriptor::HeapPlans,
    pending_direct_seeds: std::sync::Mutex<Vec<std::sync::Weak<crate::surface::Image>>>,
    has_direct_seeds: AtomicBool,
    pub mesh: Option<ash::ext::mesh_shader::Device>,
    pub timestamps: Option<crate::timestamp::Support>,
    pub vk: ash::Device,
    pub queue: vk::Queue,
    pub family: u32,
    pub heaps: vk::PhysicalDeviceMemoryProperties,
    pub name: String,
    pub caps: crate::GpuCaps,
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
            work: Default::default(),
            sparse_bind: Default::default(),
            color_pipelines: Default::default(),
            stencil_pipelines: Default::default(),
            gpl: Default::default(),
            upload_arenas: Default::default(),
            publication_pools: Default::default(),
            artifacts: Default::default(),
            heap_plans: Default::default(),
            pending_direct_seeds: Default::default(),
            has_direct_seeds: AtomicBool::new(false),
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

    pub(crate) fn push_direct_seed(&self, surface: &crate::Surface) {
        let mut pending = self
            .pending_direct_seeds
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        pending.push(Arc::downgrade(&surface.0));
        self.has_direct_seeds.store(true, Ordering::Release);
    }

    pub(crate) fn take_direct_seeds(&self) -> Vec<crate::Surface> {
        if !self.has_direct_seeds.load(Ordering::Acquire) {
            return Vec::new();
        }
        let pending = {
            let mut pending = self
                .pending_direct_seeds
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            self.has_direct_seeds.store(false, Ordering::Release);
            std::mem::take(&mut *pending)
        };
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
        self.sparse_bind.destroy(&self.vk);
    }
}
