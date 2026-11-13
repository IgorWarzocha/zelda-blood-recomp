//! Guest semantic references do not require permanent native image residency.
use super::*;
mod index;

const CANONICAL_BUDGET: u64 = 4 * 1024 * 1024 * 1024;
const PROCESS_HEADROOM: u64 = 3 * 1024 * 1024 * 1024;
const MIN_CANONICAL_BUDGET: u64 = 64 * 1024 * 1024;
const CANONICAL_HYSTERESIS: u64 = 128 * 1024 * 1024;
const RESIDENT_GROWTH: u64 = 256 * 1024 * 1024;

#[derive(Default)]
pub(in crate::native::replay) struct TextureCache {
    pub(in crate::native::replay::textures) captures: source::Captures,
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
    heap_resident_gap_after_release: Option<u64>,
    pressure_low: bool,
    readonly_releases: u64,
    protected_pressure: u64,
    evictions: u64,
}

impl Executor {
    fn release_texture_heap(&mut self, phase: &str) {
        self.texture_cache.last_heap_release = Some(std::time::Instant::now());
        if let Some(release) = platform::memory::release_idle_heap() {
            self.texture_cache.heap_resident_gap_after_release = release
                .rss_after
                .map(|rss| rss.saturating_sub(release.after.live_bytes));
            let reclaimed = release
                .rss_before
                .zip(release.rss_after)
                .map_or(0, |(before, after)| before.saturating_sub(after));
            // Fragmented free arenas may yield almost no physical pages.
            // Do not repeatedly stall the replay worker trimming the same heap.
            self.texture_cache.heap_release_interval =
                std::time::Duration::from_secs(if reclaimed >= 128 * 1024 * 1024 {
                    5
                } else {
                    30
                });
            eprintln!(
                "nvn: host idle-heap release phase={phase} live_before={} live_after={} free_arena_before={} free_arena_after={} rss_before={:?} rss_after={:?} released={}; native GPU work and live allocations retained",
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

    fn update_texture_memory_budget(&mut self) {
        if self
            .texture_cache
            .last_pressure
            .is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(500))
        {
            return;
        }
        self.texture_cache.last_pressure = Some(std::time::Instant::now());
        let Some(mut pressure) = platform::memory::memory_pressure() else {
            static UNAVAILABLE: std::sync::Once = std::sync::Once::new();
            UNAVAILABLE.call_once(|| eprintln!("nvn: host memory pressure sampling unavailable; retaining the last bounded canonical cache budget"));
            return;
        };
        // Free arena bytes include decommitted pages, while RSS also includes
        // non-libc mappings. Growth of their measured gap is a reclaim attempt
        // trigger, not a claim that all of that gap is reclaimable. Feedback
        // below backs off ineffective attempts without dropping live owners.
        let resident_gap_growth =
            pressure
                .rss_bytes
                .zip(pressure.heap)
                .is_some_and(|(rss, heap)| {
                    self.texture_cache
                        .heap_resident_gap_after_release
                        .is_some_and(|previous| {
                            rss.saturating_sub(heap.live_bytes)
                                >= previous.saturating_add(RESIDENT_GROWTH)
                        })
                });
        if (pressure.available_bytes < PROCESS_HEADROOM || resident_gap_growth)
            && pressure
                .heap
                .is_some_and(|heap| heap.free_arena_bytes >= 128 * 1024 * 1024)
            && self
                .texture_cache
                .last_heap_release
                .is_none_or(|at| at.elapsed() >= self.texture_cache.heap_release_interval)
        {
            // Reclaim already-free native compiler/driver/Rust arena pages
            // before evicting useful texture data. This never frees live work.
            self.release_texture_heap(if resident_gap_growth {
                "resident-free-page-growth"
            } else {
                "resident-pressure"
            });
            pressure = platform::memory::memory_pressure().unwrap_or(pressure);
        }
        let budget = self
            .texture_cache
            .canonical_bytes
            .saturating_add(pressure.available_bytes)
            .saturating_sub(PROCESS_HEADROOM)
            .clamp(MIN_CANONICAL_BUDGET, CANONICAL_BUDGET);
        self.texture_cache.pressure_low =
            pressure.available_bytes < PROCESS_HEADROOM + 512 * 1024 * 1024;
        if self.texture_cache.canonical_budget.abs_diff(budget) >= 64 * 1024 * 1024 {
            eprintln!(
                "nvn: canonical residency headroom budget_bytes={budget} maximum={CANONICAL_BUDGET} reserve={PROCESS_HEADROOM} cache_bytes={} available_bytes={} host_available_bytes={} cgroup_limit={:?} cgroup_charge={:?} rss_bytes={:?} heap={:?}; inactive canonical data evictable, prepared GPU objects retained",
                self.texture_cache.canonical_bytes,
                pressure.available_bytes,
                pressure.host_available_bytes,
                pressure.cgroup_limit,
                pressure.cgroup_charge,
                pressure.rss_bytes,
                pressure.heap
            );
        }
        self.texture_cache.canonical_budget = budget;
    }

    pub(in crate::native::replay::textures) fn trim_texture_cache(
        &mut self,
        runtime: &Runtime,
    ) -> Result<(), Error> {
        if !self.texture_cache.gpu_budget_initialized {
            self.texture_cache.gpu_budget_initialized = true;
            self.texture_cache.gpu_budget = self.gpu.texture_cache_budget_bytes();
            self.texture_cache.canonical_budget = CANONICAL_BUDGET;
            eprintln!(
                "nvn: native texture residency budget gpu_bytes={} canonical_bytes={CANONICAL_BUDGET}; guest handles/recordings survive native LRU eviction, physical users retain resources",
                self.texture_cache.gpu_budget
            );
            // All preparation calls have returned before the first guest
            // texture consumer. Drop no native objects: return only free libc
            // arenas left by translation/native compilation to the OS.
            self.release_texture_heap("first-live-resource-after-preparation");
        }
        self.update_texture_memory_budget();
        let budget = self.gpu.texture_cache_budget_bytes();
        if self.texture_cache.gpu_budget.abs_diff(budget) >= 64 * 1024 * 1024 {
            eprintln!(
                "nvn: native texture residency budget adjusted previous={} current={budget} logical_bytes={} physical_bytes={}; actual device heap headroom, CPU shadow budget independent",
                self.texture_cache.gpu_budget,
                self.texture_cache.gpu_bytes,
                self.gpu.allocated_texture_bytes(),
            );
        }
        self.texture_cache.gpu_budget = budget;
        let canonical_before = self.texture_cache.canonical_bytes;
        // RAM and VRAM are independent ownership budgets. A CPU shadow deficit
        // must never enter native-image retirement: doing so emptied VRAM while
        // unrelated live host allocations kept RSS high, then reuploaded it all.
        if self.texture_cache.canonical_bytes
            > self
                .texture_cache
                .canonical_budget
                .saturating_add(CANONICAL_HYSTERESIS)
        {
            let target = self
                .texture_cache
                .canonical_budget
                .saturating_sub(CANONICAL_HYSTERESIS)
                .max(MIN_CANONICAL_BUDGET);
            while self.texture_cache.canonical_bytes > target {
                let candidate = self.texture_cache.inactive.oldest().find(|serial| {
                    let t = &self.textures[serial];
                    t.canonical_bytes != 0
                        && !t.progress.pending()
                        && t.resident.as_ref().is_none_or(|r| !r.unsnapshotted)
                });
                let Some(serial) = candidate else {
                    // Dirty, pending and current-operation baselines are live
                    // coherency state, not evictable copies. Report the actual
                    // protected floor instead of destroying native GPU work.
                    self.texture_cache.protected_pressure += 1;
                    let n = self.texture_cache.protected_pressure;
                    if n.is_power_of_two() {
                        eprintln!(
                            "nvn: canonical shadow pressure protected={n} retained_bytes={} target_bytes={target} native_gpu_bytes={}; dirty/pending/current baselines retained, RAM pressure cannot evict GPU images",
                            self.texture_cache.canonical_bytes, self.texture_cache.gpu_bytes
                        );
                    }
                    break;
                };
                if !self.release_published_texture_owner(runtime, serial).map_err(|error| {
                    error.context(format!("reclaim inactive published texture shadow serial={serial}; native GPU allocation retained"))
                })? {
                    return Err(Error::Unsupported(
                        "canonical shadow candidate became unpublished".into(),
                    ));
                }
                let texture = self.textures.get_mut(&serial).unwrap();
                let bytes = {
                    let mut canonical = texture.shadow.lock().map_err(|_| Error::Argument)?;
                    let bytes = canonical.bytes.clone();
                    canonical.replace(Default::default(), 0);
                    bytes
                };
                self.texture_cache.canonical_bytes -= texture.canonical_bytes;
                texture.canonical_bytes = 0;
                drop(bytes);
                self.texture_cache.readonly_releases += 1;
                let n = self.texture_cache.readonly_releases;
                if n.is_power_of_two() {
                    eprintln!(
                        "nvn: published canonical shadows released={n} canonical_bytes={} target_bytes={target} native_gpu_bytes={}; native images retained, later writers reacquire validated baselines",
                        self.texture_cache.canonical_bytes, self.texture_cache.gpu_bytes
                    );
                }
            }
        }
        // Enter the native LRU only for actual device-residency pressure, with
        // a low-water mark to avoid reallocating around one allocation boundary.
        let gpu_target = budget.saturating_sub((budget / 8).min(512 * 1024 * 1024));
        let gpu_pressure = self.texture_cache.gpu_bytes > budget;
        while gpu_pressure && self.texture_cache.gpu_bytes > gpu_target {
            let candidates = || {
                self.texture_cache
                    .inactive
                    .oldest()
                    .map(|serial| (serial, &self.textures[&serial]))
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
                self.retire_texture(serial)?;
                self.texture_cache.evictions += 1;
                let n = self.texture_cache.evictions;
                if n.is_power_of_two() {
                    eprintln!(
                        "nvn: native texture LRU evictions={n} live_images={} gpu_bytes={} canonical_bytes={} physically_allocated_bytes={}",
                        self.textures.len(),
                        self.texture_cache.gpu_bytes,
                        self.texture_cache.canonical_bytes,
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
                if runtime.replay_recording {
                    self.recording_budget_yield = true;
                    return Err(Error::ReplayDependency(runtime.active_replay_epoch()?));
                }
                // A completion/presentation loan cannot suspend a recording
                // it does not own. Keep its pending resources until the next
                // replay admission can apply the same pressure boundary.
                break;
            }
            static OVERSIZE: std::sync::Once = std::sync::Once::new();
            OVERSIZE.call_once(|| eprintln!("nvn: one active draw/dispatch exceeds native texture cache budget; current resources remain owned, not dropped"));
            break;
        }
        if canonical_before.saturating_sub(self.texture_cache.canonical_bytes) >= 128 * 1024 * 1024
            && self.texture_cache.pressure_low
            && self
                .texture_cache
                .last_heap_release
                .is_none_or(|at| at.elapsed() >= self.texture_cache.heap_release_interval)
            && platform::memory::heap_usage()
                .is_some_and(|heap| heap.free_arena_bytes >= 128 * 1024 * 1024)
        {
            self.release_texture_heap("canonical-shadow-release-native-images-retained");
        }
        // Include deferred destruction in pressure accounting. A short queue
        // overshoot is fine, unbounded replacement faster than GPU retirement
        // is not. Yield without advancing the current guest command.
        if runtime.replay_recording
            && self.texture_cache.gpu_bytes <= budget
            && self.gpu.allocated_texture_bytes() > budget + budget / 2
        {
            // Completion waiters observe hardware independently, but only the
            // renderer reclaims its deferred image destruction callbacks.
            // A cache-hit retry may record no Vulkan operation of its own.
            self.gpu.poll_completed().map_err(Error::Renderer)?;
            if self.gpu.allocated_texture_bytes() > budget + budget / 2 {
                self.recording_budget_yield = true;
                return Err(Error::ReplayDependency(runtime.active_replay_epoch()?));
            }
        }
        Ok(())
    }
}
