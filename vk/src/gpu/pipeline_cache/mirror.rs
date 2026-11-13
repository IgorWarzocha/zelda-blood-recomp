//! Only serialization owns the mirror's driver IR, never the idle worker.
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
    fn open(device: &ash::Device) -> Result<Self, vk::Result> {
        let handle =
            unsafe { device.create_pipeline_cache(&vk::PipelineCacheCreateInfo::default(), None) }?;
        Ok(Self {
            device: device.clone(),
            handle,
        })
    }

    pub(super) fn capture(
        device: &ash::Device,
        live: &RwLock<State>,
        saved: u64,
        path: &Path,
    ) -> io::Result<Option<(u64, mapped::Snapshot)>> {
        // Do not allocate an idle mirror or hold the creation lease while
        // constructing it. The write lease below rechecks the real generation.
        {
            let state = match live.try_read() {
                Ok(state) => state,
                Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => return Ok(None),
            };
            if state.generation.load(Ordering::Relaxed) == saved
                || state.handle == vk::PipelineCache::null()
            {
                return Ok(None);
            }
        }
        let mirror = Self::open(device).map_err(|error| {
            io::Error::other(format!("pipeline cache mirror create: {error:?}"))
        })?;
        // Only merge reads the live cache; serialization cannot hold up later
        // pipeline creation and never mutates the live cache.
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
        unsafe { device.merge_pipeline_caches(mirror.handle, &[state.handle]) }
            .map_err(|error| io::Error::other(format!("pipeline cache mirror merge: {error:?}")))?;
        let merge_ms = started.elapsed().as_millis();
        drop(state);
        let started = Instant::now();
        let snapshot = mapped::Snapshot::capture(device, mirror.handle, path)?;
        let serialize_ms = started.elapsed().as_millis();
        // Snapshot owns the serialized file mapping. Keep no second historical
        // driver cache while hashing/flushing it or waiting for the next save.
        drop(mirror);
        eprintln!(
            "vk.pipeline_cache snapshot_source=worker-mirror creations={generation} merge_ms={merge_ms} serialize_ms={serialize_ms} creation_lock=merge_only mirror_retained=false"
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
