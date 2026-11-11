//! Guest semantic references do not require permanent native image residency.
use super::*;

const CANONICAL_BUDGET: u64 = 4 * 1024 * 1024 * 1024;
const PROCESS_HEADROOM: u64 = 3 * 1024 * 1024 * 1024;
const MIN_CANONICAL_BUDGET: u64 = 64 * 1024 * 1024;

#[derive(Default)]
pub(in crate::native::replay) struct TextureCache {
    pub(in crate::native::replay) clock: u64,
    pub(in crate::native::replay) gpu_bytes: u64,
    pub(in crate::native::replay) canonical_bytes: u64,
    gpu_budget: u64,
    canonical_budget: u64,
    last_pressure: Option<std::time::Instant>,
    last_heap_release: Option<std::time::Instant>,
    pressure_low: bool,
    readonly_releases: u64,
    evictions: u64,
}

impl Executor {
    fn release_texture_heap(&mut self, phase: &str) {
        self.texture_cache.last_heap_release = Some(std::time::Instant::now());
        if let Some(release) = platform::memory::release_idle_heap() {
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
        if pressure.available_bytes < PROCESS_HEADROOM
            && pressure
                .heap
                .is_some_and(|heap| heap.free_arena_bytes >= 128 * 1024 * 1024)
            && self
                .texture_cache
                .last_heap_release
                .is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(2))
        {
            // Reclaim already-free native compiler/driver/Rust arena pages
            // before evicting useful texture data. This never frees live work.
            self.release_texture_heap("resident-pressure");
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
        if self.texture_cache.gpu_budget == 0 {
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
        let budget = self.texture_cache.gpu_budget;
        let evictions_before = self.texture_cache.evictions;
        while self.texture_cache.gpu_bytes > budget
            || self.texture_cache.canonical_bytes > self.texture_cache.canonical_budget
        {
            let candidates = || {
                self.textures
                    .iter()
                    .filter(|(serial, _)| !self.operation_textures.contains(serial))
            };
            if self.texture_cache.canonical_bytes > self.texture_cache.canonical_budget {
                let readonly = candidates()
                    .filter(|(_, t)| {
                        t.canonical_bytes != 0
                            && t.resident.is_none()
                            && t.source.is_some()
                            && !t.progress.pending()
                    })
                    .min_by_key(|(_, t)| t.used_at)
                    .map(|(&serial, _)| serial);
                if let Some(serial) = readonly {
                    // Source epochs/stamps prove this native image reusable
                    // without keeping a duplicate CPU upload snapshot. A later
                    // writer bind reacquires an observed canonical baseline.
                    let texture = self.textures.get_mut(&serial).unwrap();
                    let bytes = std::mem::take(
                        &mut texture.shadow.lock().map_err(|_| Error::Argument)?.bytes,
                    );
                    self.texture_cache.canonical_bytes -= texture.canonical_bytes;
                    texture.canonical_bytes = 0;
                    drop(bytes);
                    self.texture_cache.readonly_releases += 1;
                    let n = self.texture_cache.readonly_releases;
                    if n.is_power_of_two() {
                        eprintln!(
                            "nvn: read-only canonical snapshots released={n} canonical_bytes={} budget_bytes={} native_gpu_bytes={}; source proofs and native images retained",
                            self.texture_cache.canonical_bytes,
                            self.texture_cache.canonical_budget,
                            self.texture_cache.gpu_bytes
                        );
                    }
                    continue;
                }
            }
            let clean = candidates()
                .filter(|(_, t)| {
                    !t.progress.pending()
                        && t.resident
                            .as_ref()
                            .is_none_or(|r| r.dirty.is_empty() || !r.unsnapshotted)
                })
                .min_by_key(|(_, t)| t.used_at)
                .map(|(&serial, _)| serial);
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
            if let Some(serial) = candidates()
                .filter(|(_, t)| !t.progress.pending())
                .min_by_key(|(_, t)| t.used_at)
                .map(|(&serial, _)| serial)
            {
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
        if self.texture_cache.evictions != evictions_before
            && self.texture_cache.pressure_low
            && self
                .texture_cache
                .last_heap_release
                .is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(2))
            && platform::memory::heap_usage()
                .is_some_and(|heap| heap.free_arena_bytes >= 128 * 1024 * 1024)
        {
            self.release_texture_heap("canonical-cache-pressure-eviction");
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
