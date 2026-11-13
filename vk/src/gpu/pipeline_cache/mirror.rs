//! Persistence owns a separate Vulkan cache, not the live creation lock.
use super::{State, mapped};
use ash::vk;
use std::{
    io,
    path::Path,
    sync::{RwLock, atomic::Ordering},
    time::Instant,
};

pub(super) struct Mirror {
    device: ash::Device,
    handle: vk::PipelineCache,
}

impl Mirror {
    pub(super) fn open(device: &ash::Device) -> Result<Self, vk::Result> {
        let handle =
            unsafe { device.create_pipeline_cache(&vk::PipelineCacheCreateInfo::default(), None) }?;
        Ok(Self {
            device: device.clone(),
            handle,
        })
    }

    pub(super) fn capture(
        &mut self,
        live: &RwLock<State>,
        saved: u64,
        path: &Path,
    ) -> io::Result<Option<(u64, mapped::Snapshot)>> {
        // Only merge reads the live cache. The mirror has exactly one owner;
        // later creation cannot mutate the cache being queried/serialized.
        let state = match live.try_write() {
            Ok(state) => state,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return Ok(None),
        };
        let generation = state.generation.load(Ordering::Relaxed);
        if generation == saved || state.handle == vk::PipelineCache::null() {
            return Ok(None);
        }
        let started = Instant::now();
        unsafe {
            self.device
                .merge_pipeline_caches(self.handle, &[state.handle])
        }
        .map_err(|error| io::Error::other(format!("pipeline cache mirror merge: {error:?}")))?;
        let merge_ms = started.elapsed().as_millis();
        drop(state);
        let started = Instant::now();
        let snapshot = mapped::Snapshot::capture(&self.device, self.handle, path)?;
        eprintln!(
            "vk.pipeline_cache snapshot_source=worker-mirror creations={generation} merge_ms={merge_ms} serialize_ms={} creation_lock=merge_only",
            started.elapsed().as_millis()
        );
        Ok(Some((generation, snapshot)))
    }
}

impl Drop for Mirror {
    fn drop(&mut self) {
        // The persistence worker is joined before Logical destroys the device.
        unsafe { self.device.destroy_pipeline_cache(self.handle, None) };
    }
}
