//! CPU-only reclamation: native image owners and queued GPU work stay intact.
use super::*;

impl Executor {
    pub(in crate::native::replay) fn reclaim_compute_headroom(
        &mut self,
        runtime: &Runtime,
        words: usize,
    ) -> Result<(), Error> {
        let required = platform::memory::CompilationPermit::driver_headroom(words).max(
            PROCESS_HEADROOM
                .saturating_add(platform::memory::CompilationPermit::driver_estimate(words)),
        );
        self.reclaim_cold_headroom(runtime, required)
    }

    pub(in crate::native::replay) fn reclaim_cold_headroom(
        &mut self,
        runtime: &Runtime,
        required: u64,
    ) -> Result<(), Error> {
        let Some(mut before) = platform::memory::memory_pressure() else {
            // The driver admission boundary reports unavailable pressure data.
            return Ok(());
        };
        if before.available_bytes >= required {
            return Ok(());
        }
        if before
            .heap
            .is_some_and(|heap| heap.free_arena_bytes >= CANONICAL_HYSTERESIS)
            && self
                .texture_cache
                .last_heap_release
                .is_none_or(|at| at.elapsed() >= self.texture_cache.heap_release_interval)
        {
            self.release_texture_heap("before-required-cold-free-arenas");
            before = platform::memory::memory_pressure().unwrap_or(before);
            if before.available_bytes >= required {
                return Ok(());
            }
        }
        // A cold compiler cannot run the renderer's retirement loop. Return
        // safe CPU duplicates before admission, never wait on an unsealed prefix.
        let canonical_before = self.texture_cache.canonical_bytes;
        let target = canonical_before.saturating_sub(required - before.available_bytes);
        self.reclaim_canonical_shadows(runtime, target)?;
        let reclaimed = canonical_before.saturating_sub(self.texture_cache.canonical_bytes);
        let buffer_reclaimed = self.reclaim_buffer_baselines(
            required
                .saturating_sub(before.available_bytes)
                .saturating_sub(reclaimed),
        )?;
        if reclaimed != 0 || buffer_reclaimed != 0 {
            self.release_texture_heap("before-required-cold-compiler");
        }
        eprintln!(
            "nvn: required cold host headroom required_bytes={required} available_before={} available_after={:?} canonical_released_bytes={reclaimed} buffer_baseline_released_bytes={buffer_reclaimed} canonical_retained_bytes={}; published inactive CPU shadows and unowned buffer baselines only, native images and dirty/pending/current baselines retained",
            before.available_bytes,
            platform::memory::memory_pressure().map(|p| p.available_bytes),
            self.texture_cache.canonical_bytes
        );
        Ok(())
    }

    pub(super) fn reclaim_canonical_shadows(
        &mut self,
        runtime: &Runtime,
        target: u64,
    ) -> Result<(), Error> {
        while self.texture_cache.canonical_bytes > target {
            let candidate = self
                .texture_cache
                .inactive
                .canonical_oldest()
                .find(|serial| {
                    let t = &self.textures[serial];
                    t.canonical_bytes != 0
                        && !t.progress.pending()
                        && t.resident.as_ref().is_none_or(|r| !r.unsnapshotted)
                });
            let Some(serial) = candidate else {
                // Dirty, pending and current-operation baselines are live
                // coherency state, not evictable copies.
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
        Ok(())
    }
}
