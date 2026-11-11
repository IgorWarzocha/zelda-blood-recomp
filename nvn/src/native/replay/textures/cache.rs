//! Guest semantic references do not require permanent native image residency.
use super::*;

const CANONICAL_BUDGET: u64 = 4 * 1024 * 1024 * 1024;

#[derive(Default)]
pub(in crate::native::replay) struct TextureCache {
    pub(in crate::native::replay) clock: u64,
    pub(in crate::native::replay) gpu_bytes: u64,
    pub(in crate::native::replay) canonical_bytes: u64,
    gpu_budget: u64,
    evictions: u64,
}

impl Executor {
    pub(in crate::native::replay::textures) fn trim_texture_cache(
        &mut self,
        runtime: &Runtime,
    ) -> Result<(), Error> {
        if self.texture_cache.gpu_budget == 0 {
            self.texture_cache.gpu_budget = self.gpu.texture_cache_budget_bytes();
            eprintln!(
                "nvn: native texture residency budget gpu_bytes={} canonical_bytes={CANONICAL_BUDGET}; guest handles/recordings survive native LRU eviction, physical users retain resources",
                self.texture_cache.gpu_budget
            );
        }
        let budget = self.texture_cache.gpu_budget;
        while self.texture_cache.gpu_bytes > budget
            || self.texture_cache.canonical_bytes > CANONICAL_BUDGET
        {
            let candidates = || {
                self.textures
                    .iter()
                    .filter(|(serial, _)| !self.operation_textures.contains(serial))
            };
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
