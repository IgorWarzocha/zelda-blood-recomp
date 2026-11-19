//! Guest semantic references do not require permanent native image residency.
use super::*;
use crate::native::DeviceSession;
mod index;
mod shadows;

const CANONICAL_BUDGET: u64 = 4 * 1024 * 1024 * 1024;
const PROCESS_HEADROOM: u64 = 3 * 1024 * 1024 * 1024;
const MIN_CANONICAL_BUDGET: u64 = 64 * 1024 * 1024;
const CANONICAL_HYSTERESIS: u64 = 128 * 1024 * 1024;

#[derive(Default)]
pub(in crate::native::replay) struct TextureCache {
    pub(in crate::native::replay::textures) captures: source::Captures,
    pub(in crate::native::replay::textures) full_coverage: coverage::WholePlans,
    pub(in crate::native::replay::textures) selected_coverage: coverage::SelectionPlans,
    pub(in crate::native::replay) source_backings:
        crate::native::replay::backing_index::BackingIndex,
    pub(in crate::native::replay) inactive: index::Index,
    pub(in crate::native::replay::textures) upload: super::upload::workspace::Workspace,
    pub(in crate::native::replay) clock: u64,
    pub(in crate::native::replay) gpu_bytes: u64,
    pub(in crate::native::replay) canonical_bytes: u64,
    gpu_budget: u64,
    gpu_budget_initialized: bool,
    canonical_budget: u64,
    last_pressure: Option<std::time::Instant>,
    last_heap_release: Option<std::time::Instant>,
    heap_release_interval: std::time::Duration,
    pressure_low: bool,
    readonly_releases: u64,
    protected_pressure: u64,
    evictions: u64,
    pub(in crate::native::replay::textures) source_revision: u64,
}

impl Executor {
    fn release_texture_heap(&mut self, phase: &str) {
        self.memory.cache.last_heap_release = Some(std::time::Instant::now());
        let started = std::time::Instant::now();
        if let Some(release) = platform::memory::release_idle_heap() {
            let reclaimed = release
                .rss_before
                .zip(release.rss_after)
                .map_or(0, |(before, after)| before.saturating_sub(after));
            // Fragmented free arenas may yield almost no physical pages.
            // Do not repeatedly stall the replay worker trimming the same heap.
            self.memory.cache.heap_release_interval =
                std::time::Duration::from_secs(if reclaimed >= 128 * 1024 * 1024 {
                    5
                } else {
                    30
                });
            eprintln!(
                "nvn: host idle-heap release phase={phase} elapsed_us={} live_before={} live_after={} free_arena_before={} free_arena_after={} rss_before={:?} rss_after={:?} released={}; native GPU work and live allocations retained",
                started.elapsed().as_micros(),
                release.before.live_bytes,
                release.after.live_bytes,
                release.before.free_arena_bytes,
                release.after.free_arena_bytes,
                release.rss_before,
                release.rss_after,
                release.released
            );
        } else {
            static UNAVAILABLE: std::sync::Once = std::sync::Once::new();
            UNAVAILABLE.call_once(|| eprintln!("nvn: libc idle-heap release unavailable; canonical residency still follows measured host/cgroup headroom"));
        }
    }

    fn update_texture_memory_budget(&mut self) -> Result<(), Error> {
        if self
            .memory
            .cache
            .last_pressure
            .is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(500))
        {
            return Ok(());
        }
        self.memory.cache.last_pressure = Some(std::time::Instant::now());
        let Some(mut pressure) = platform::memory::memory_headroom() else {
            static UNAVAILABLE: std::sync::Once = std::sync::Once::new();
            UNAVAILABLE.call_once(|| eprintln!("nvn: host memory pressure sampling unavailable; retaining the last bounded canonical cache budget"));
            return Ok(());
        };
        // mallinfo2 and malloc_trim lock libc arenas shared with guest/native
        // producers. Sample kernel headroom normally; allocator introspection
        // and trimming belong only to actual pressure, not RSS growth alone.
        if pressure.available_bytes < PROCESS_HEADROOM
            && self
                .memory
                .cache
                .last_heap_release
                .is_none_or(|at| at.elapsed() >= self.memory.cache.heap_release_interval)
            && platform::memory::heap_usage()
                .is_some_and(|heap| heap.free_arena_bytes >= 128 * 1024 * 1024)
        {
            // Reclaim already-free native compiler/driver/Rust arena pages
            // before evicting useful texture data. This never frees live work.
            self.release_texture_heap("resident-pressure");
            pressure = platform::memory::memory_headroom().unwrap_or(pressure);
        }
        let released = self
            .reclaim_buffer_baselines(PROCESS_HEADROOM.saturating_sub(pressure.available_bytes))?;
        if released != 0 {
            if released >= CANONICAL_HYSTERESIS
                && self
                    .memory
                    .cache
                    .last_heap_release
                    .is_none_or(|at| at.elapsed() >= self.memory.cache.heap_release_interval)
            {
                self.release_texture_heap("unowned-buffer-baseline-release");
            }
            pressure = platform::memory::memory_headroom().unwrap_or(pressure);
        }
        let budget = self
            .memory
            .cache
            .canonical_bytes
            .saturating_add(pressure.available_bytes)
            .saturating_sub(PROCESS_HEADROOM)
            .clamp(MIN_CANONICAL_BUDGET, CANONICAL_BUDGET);
        self.memory.cache.pressure_low =
            pressure.available_bytes < PROCESS_HEADROOM + 512 * 1024 * 1024;
        if self.memory.cache.canonical_budget.abs_diff(budget) >= 64 * 1024 * 1024 {
            eprintln!(
                "nvn: canonical residency headroom budget_bytes={budget} maximum={CANONICAL_BUDGET} reserve={PROCESS_HEADROOM} cache_bytes={} available_bytes={} host_available_bytes={} cgroup_limit={:?} cgroup_charge={:?} rss_bytes={:?} heap={:?}; inactive canonical data evictable, prepared GPU objects retained",
                self.memory.cache.canonical_bytes,
                pressure.available_bytes,
                pressure.host_available_bytes,
                pressure.cgroup_limit,
                pressure.cgroup_charge,
                pressure.rss_bytes,
                pressure.heap
            );
        }
        self.memory.cache.canonical_budget = budget;
        Ok(())
    }

    pub(in crate::native::replay::textures) fn trim_texture_cache(
        &mut self,
        runtime: &DeviceSession,
    ) -> Result<(), Error> {
        self.trim_texture_cache_projected(runtime, 0, 0)
    }

    pub(in crate::native::replay::textures) fn trim_texture_cache_projected(
        &mut self,
        runtime: &DeviceSession,
        logical_bytes: u64,
        new_physical_bytes: u64,
    ) -> Result<(), Error> {
        if !self.memory.cache.gpu_budget_initialized {
            self.memory.cache.gpu_budget_initialized = true;
            self.memory.cache.gpu_budget = self.gpu.texture_cache_budget_bytes();
            self.memory.cache.canonical_budget = CANONICAL_BUDGET;
            eprintln!(
                "nvn: native texture residency budget gpu_bytes={} canonical_bytes={CANONICAL_BUDGET}; guest handles/recordings survive native LRU eviction, physical users retain resources",
                self.memory.cache.gpu_budget
            );
            // All preparation calls have returned before the first guest
            // texture consumer. Drop no native objects: return only free libc
            // arenas left by translation/native compilation to the OS.
            self.release_texture_heap("first-live-resource-after-preparation");
        }
        self.update_texture_memory_budget()?;
        let mut budget = self.gpu.texture_cache_budget_bytes_for(new_physical_bytes);
        if self
            .gpu
            .allocated_texture_bytes()
            .saturating_add(new_physical_bytes)
            > budget
        {
            // Completion can move retired images into the idle pool. Reclaim
            // those allocations before asking live cache owners to make room.
            self.gpu.poll_completed().map_err(Error::Renderer)?;
            budget = self.gpu.texture_cache_budget_bytes_for(new_physical_bytes);
        }
        if self.memory.cache.gpu_budget.abs_diff(budget) >= 64 * 1024 * 1024 {
            eprintln!(
                "nvn: native texture residency budget adjusted previous={} current={budget} logical_bytes={} physical_bytes={}; actual device heap headroom, CPU shadow budget independent",
                self.memory.cache.gpu_budget,
                self.memory.cache.gpu_bytes,
                self.gpu.allocated_texture_bytes(),
            );
        }
        self.memory.cache.gpu_budget = budget;
        self.memory
            .cache
            .inactive
            .budget(budget, |serial| self.operation_textures.contains(&serial));
        let canonical_before = self.memory.cache.canonical_bytes;
        // RAM and VRAM are independent ownership budgets. A CPU shadow deficit
        // must never enter native-image retirement: doing so emptied VRAM while
        // unrelated live host allocations kept RSS high, then reuploaded it all.
        if self.memory.cache.canonical_bytes
            > self
                .memory
                .cache
                .canonical_budget
                .saturating_add(CANONICAL_HYSTERESIS)
        {
            let target = self
                .memory
                .cache
                .canonical_budget
                .saturating_sub(CANONICAL_HYSTERESIS)
                .max(MIN_CANONICAL_BUDGET);
            self.reclaim_canonical_shadows(runtime, target)?;
        }
        // Enter the native LRU only for actual device-residency pressure, with
        // a low-water mark to avoid reallocating around one allocation boundary.
        let gpu_target = budget.saturating_sub((budget / 8).min(512 * 1024 * 1024));
        let gpu_pressure = self.memory.cache.gpu_bytes.saturating_add(logical_bytes) > budget
            || self
                .gpu
                .allocated_texture_bytes()
                .saturating_add(new_physical_bytes)
                > budget;
        if gpu_pressure {
            // Resolve/protect the draw's actual alias sources before the first
            // eviction. Reusable views under budget need no directory pass.
            self.materialize_deferred_image_sources(runtime)?;
        }
        // Stop at the logical low-water mark while actual retirement is pending.
        // Without retirement debt, physical pressure still needs ordinary LRU
        // candidates or the existing protected-working-set overshoot policy.
        let mut protected_working_set = false;
        while gpu_pressure {
            if protected_working_set
                || self.memory.cache.gpu_bytes.saturating_add(logical_bytes) <= gpu_target
            {
                self.gpu.poll_completed().map_err(Error::Renderer)?;
                // Completion moves retired images into the idle pool; only its
                // destruction reduces physical bytes. Reclaim it before waiting.
                budget = self.gpu.texture_cache_budget_bytes_for(new_physical_bytes);
                let physical = self.gpu.allocated_texture_bytes();
                if physical.saturating_add(new_physical_bytes) <= budget {
                    break;
                }
                let retiring = self.gpu.retiring_texture_bytes();
                if retiring != 0 {
                    if runtime.phase.recording() {
                        static YIELDS: std::sync::atomic::AtomicU64 =
                            std::sync::atomic::AtomicU64::new(0);
                        let n = YIELDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                        if n.is_power_of_two() {
                            eprintln!(
                                "nvn: physical image retirement yields={n} logical_bytes={} physical_bytes={physical} retiring_bytes={retiring} next_logical_bytes={logical_bytes} next_physical_bytes={new_physical_bytes} budget_bytes={budget}; submit real recording prefix before retry/allocation, pending users retained",
                                self.memory.cache.gpu_bytes,
                            );
                        }
                        self.recording_budget_yield = Some("image-retirement-budget");
                        return Err(Error::blocked_on_replay(runtime.active_replay_epoch()?));
                    }
                    break;
                }
                if protected_working_set {
                    // Live presentation/scene/operation owners cannot retire
                    // merely by sealing this same empty preparation prefix.
                    static OVERSIZE: std::sync::Once = std::sync::Once::new();
                    OVERSIZE.call_once(|| eprintln!(
                        "nvn: prepared command working sets exceed native texture cache budget logical_bytes={} physical_bytes={physical} retiring_bytes=0 next_logical_bytes={logical_bytes} next_physical_bytes={new_physical_bytes} budget_bytes={budget}; no reclaimable candidate or pending image destruction, protected owners retained through one-operation overshoot",
                        self.memory.cache.gpu_bytes,
                    ));
                    break;
                }
            }
            let candidates = || {
                self.memory
                    .cache
                    .inactive
                    .oldest()
                    // A published ticket can still own its native identity
                    // until the renderer validates and retires its consumer receipt.
                    .filter(|serial| {
                        !self.operation_textures.contains(serial)
                            && !self.image_consumers.pinned(*serial)
                    })
                    .map(|serial| (serial, &self.memory.images[&serial]))
            };
            let clean = candidates()
                .find(|(_, t)| {
                    !t.progress.pending()
                        && t.resident
                            .as_ref()
                            .is_none_or(|r| r.dirty.is_empty() || !r.unsnapshotted)
                })
                .map(|(serial, _)| serial);
            if let Some(serial) = clean {
                // Canonical bytes are already physically published. Future
                // uses reconstruct from the current guest backing, not stale
                // cached pixels. No guest object or command handle is deleted.
                runtime.track_resident_texture(serial, None)?;
                self.memory.cache.inactive.evicted(serial);
                self.retire_texture(serial)?;
                self.memory.cache.evictions += 1;
                let n = self.memory.cache.evictions;
                if n.is_power_of_two() {
                    eprintln!(
                        "nvn: native texture LRU evictions={n} live_images={} gpu_bytes={} canonical_bytes={} physically_allocated_bytes={}",
                        self.memory.images.len(),
                        self.memory.cache.gpu_bytes,
                        self.memory.cache.canonical_bytes,
                        self.gpu.allocated_texture_bytes()
                    );
                }
                continue;
            }
            let dirty = candidates()
                .find(|(_, t)| !t.progress.pending())
                .map(|(serial, _)| serial);
            if let Some(serial) = dirty {
                // Dirty bytes cannot be discarded to make a budget look met.
                // This real retirement consumer uses the ordinary canonical
                // dependency/CPU conflict path, including prefix suspension.
                static REPORTED: std::sync::Once = std::sync::Once::new();
                REPORTED.call_once(|| eprintln!("nvn: native texture pressure requires canonical ownership release; no dirty-image eviction"));
                self.materialize_texture(runtime, serial)?;
                continue;
            }
            if candidates().next().is_some() {
                // All reclaimable images still have physical readback users.
                // Submit this prefix and let completion release them; never
                // reuse their allocations based on a recorded token alone.
                if runtime.phase.recording() {
                    self.recording_budget_yield = Some("image-readback-retirement");
                    return Err(Error::blocked_on_replay(runtime.active_replay_epoch()?));
                }
                // A completion/presentation loan cannot suspend a recording
                // it does not own. Keep its pending resources until the next
                // replay admission can apply the same pressure boundary.
                break;
            }
            protected_working_set = true;
        }
        if canonical_before.saturating_sub(self.memory.cache.canonical_bytes) >= 128 * 1024 * 1024
            && self.memory.cache.pressure_low
            && self
                .memory
                .cache
                .last_heap_release
                .is_none_or(|at| at.elapsed() >= self.memory.cache.heap_release_interval)
            && platform::memory::heap_usage()
                .is_some_and(|heap| heap.free_arena_bytes >= 128 * 1024 * 1024)
        {
            self.release_texture_heap("canonical-shadow-release-native-images-retained");
        }
        Ok(())
    }
}
