//! CPU-only reclamation: native image owners and queued GPU work stay intact.
use super::*;
use crate::native::DeviceSession;

impl Executor {
    pub(in crate::native::replay) fn reclaim_compute_headroom(
        &mut self,
        runtime: &DeviceSession,
        words: usize,
    ) -> Result<(), Error> {
        let required = platform::memory::CompilationPermit::driver_headroom(words).max(
            PROCESS_HEADROOM
                .saturating_add(platform::memory::CompilationPermit::driver_estimate(words)),
        );
        self.reclaim_required_pipeline_headroom(runtime, required)
    }

    pub(in crate::native::replay) fn reclaim_required_pipeline_headroom(
        &mut self,
        runtime: &DeviceSession,
        required: u64,
    ) -> Result<(), Error> {
        // This attempt cannot issue its draw/dispatch: the executable is absent.
        // Its continuation pins retain native images across suspension, but its
        // prepared-view protection must not pin clean host duplicates while the
        // compiler waits for RAM. Retry rebuilds every command resource proof.
        self.clear_operation_textures();
        self.reclaim_cold_headroom(runtime, required)
    }

    pub(in crate::native::replay) fn reclaim_cold_headroom(
        &mut self,
        runtime: &DeviceSession,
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
                .memory
                .cache
                .last_heap_release
                .is_none_or(|at| at.elapsed() >= self.memory.cache.heap_release_interval)
        {
            self.release_texture_heap("before-required-cold-free-arenas");
            let Some(pressure) = platform::memory::memory_headroom() else {
                return Ok(());
            };
            before = pressure;
        }
        let mut pass = 0u64;
        while before.available_bytes < required {
            pass += 1;
            // Logical payload bytes may share owners or already be nonresident.
            // They bound each eviction batch, never satisfy physical headroom.
            let canonical_before = self.memory.cache.canonical_bytes;
            let target = canonical_before.saturating_sub(required - before.available_bytes);
            self.reclaim_canonical_shadows(runtime, target)?;
            let reclaimed = canonical_before.saturating_sub(self.memory.cache.canonical_bytes);
            if reclaimed != 0 {
                self.release_texture_heap("before-required-cold-compiler");
            }
            let after_canonical = platform::memory::memory_headroom();
            let buffer_reclaimed = if let Some(pressure) = after_canonical {
                self.reclaim_buffer_baselines(required.saturating_sub(pressure.available_bytes))?
            } else {
                0
            };
            let after = if buffer_reclaimed != 0 {
                self.release_texture_heap("before-required-cold-compiler");
                platform::memory::memory_headroom()
            } else {
                after_canonical
            };
            let outcome = match after {
                None => "observation-unavailable",
                Some(pressure) if pressure.available_bytes >= required => "sufficient",
                _ if reclaimed == 0 && buffer_reclaimed == 0 => "eligible-exhausted",
                _ => "continue",
            };
            eprintln!(
                "nvn: required cold host headroom required_bytes={required} available_before={} available_after={:?} canonical_released_bytes={reclaimed} buffer_baseline_released_bytes={buffer_reclaimed} canonical_retained_bytes={} reclaim_pass={pass} outcome={outcome}; published inactive CPU shadows and unowned buffer baselines only, native images and dirty/pending/current baselines retained",
                before.available_bytes,
                after.map(|pressure| pressure.available_bytes),
                self.memory.cache.canonical_bytes
            );
            // Each continued pass removes eligible owners/pages; this path
            // creates no replacement duplicates. Exhaustion returns the still
            // pending request to ordinary completion/external-pressure wakes.
            if outcome != "continue" {
                break;
            }
            before = after.expect("continuing reclamation has a pressure observation");
        }
        Ok(())
    }

    pub(super) fn reclaim_canonical_shadows(
        &mut self,
        runtime: &DeviceSession,
        target: u64,
    ) -> Result<(), Error> {
        if self.memory.cache.canonical_bytes <= target {
            return Ok(());
        }
        // Continuations pin the device allocation, not the published CPU copy.
        let candidates: Vec<_> = self
            .memory
            .cache
            .inactive
            .canonical_oldest()
            .filter(|serial| !self.operation_textures.contains(serial))
            .collect();
        for serial in candidates {
            if self.memory.cache.canonical_bytes <= target {
                break;
            }
            let t = &self.memory.images[&serial];
            if t.canonical_bytes == 0
                || t.progress.pending()
                || t.resident.as_ref().is_some_and(|r| r.unsnapshotted)
            {
                continue;
            }
            if !self.release_published_texture_owner(runtime, serial).map_err(|error| {
                error.context(format!("reclaim inactive published texture shadow serial={serial}; native GPU allocation retained"))
            })? {
                return Err(Error::Unsupported(
                    "canonical shadow candidate became unpublished".into(),
                ));
            }
            let texture = self.memory.images.get_mut(&serial).unwrap();
            let bytes = {
                let mut canonical = texture.shadow.lock().map_err(|_| Error::Argument)?;
                let bytes = canonical.bytes.clone();
                canonical.replace(Default::default(), 0);
                bytes
            };
            self.memory.cache.canonical_bytes -= texture.canonical_bytes;
            texture.canonical_bytes = 0;
            drop(bytes);
            self.memory.cache.readonly_releases += 1;
            let n = self.memory.cache.readonly_releases;
            if n.is_power_of_two() {
                eprintln!(
                    "nvn: published canonical shadows released={n} canonical_bytes={} target_bytes={target} native_gpu_bytes={}; native images retained, later writers reacquire validated baselines",
                    self.memory.cache.canonical_bytes, self.memory.cache.gpu_bytes
                );
            }
        }
        if self.memory.cache.canonical_bytes > target {
            self.memory.cache.protected_pressure += 1;
            let n = self.memory.cache.protected_pressure;
            if n.is_power_of_two() {
                eprintln!(
                    "nvn: canonical shadow pressure protected={n} retained_bytes={} target_bytes={target} native_gpu_bytes={}; dirty/pending/current baselines retained, RAM pressure cannot evict GPU images",
                    self.memory.cache.canonical_bytes, self.memory.cache.gpu_bytes
                );
            }
        }
        Ok(())
    }
}
