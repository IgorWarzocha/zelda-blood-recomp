use super::*;
use std::{
    collections::HashMap,
    io,
    sync::{Weak, atomic::AtomicBool},
};

type Slot = Mutex<Weak<ArtifactCache>>;

/// Only in-flight buckets are resident. Independent fixed states sharing a
/// shader bucket compile concurrently into the same Vulkan cache.
pub struct DeviceArtifacts {
    pub(super) store: Arc<store::Store>,
    active: Mutex<HashMap<[u8; 32], Arc<Slot>>>,
    verify: AtomicBool,
    witnesses: Mutex<Option<Arc<Mutex<qualification::Witnesses>>>>,
    driver: vk::DriverId,
    driver_first: bool,
}

impl DeviceArtifacts {
    /// Check the selected driver's own receipts without creating a logical
    /// device, opening the cache for writes or walking the shader inventory.
    pub fn check_domains(dir: &Path, keys: &[[u8; 32]]) -> io::Result<bool> {
        let loaded =
            Loaded::open_extensions(&[]).map_err(|e| io::Error::other(format!("{e:?}")))?;
        let adapter = crate::gpu::adapter::select(&loaded, vk::SurfaceKHR::null())
            .map_err(|e| io::Error::other(format!("{e:?}")))?;
        // SAFETY: selection returned a physical device from this instance.
        let (name, properties, _) = unsafe { cache_identity(loaded.instance(), adapter.physical) };
        let mut store = store::Store::new(
            dir.join(name).with_extension("artifacts.sqlite3"),
            properties,
        );
        store.read_only = true;
        if !store.path.try_exists()? {
            return Ok(false);
        }
        for key in keys {
            if store.verified(key)?.is_none() {
                return Ok(false);
            }
        }
        Ok(!keys.is_empty())
    }

    /// # Safety
    /// `physical` must belong to `instance`. Use with its logical device.
    pub unsafe fn new(
        instance: &ash::Instance,
        physical: vk::PhysicalDevice,
        dir: &Path,
        play: bool,
    ) -> Self {
        let (name, p, driver) = unsafe { cache_identity(instance, physical) };
        Self {
            store: Arc::new(store::Store::new(
                dir.join(name).with_extension("artifacts.sqlite3"),
                p,
            )),
            active: Default::default(),
            verify: Default::default(),
            witnesses: Default::default(),
            driver,
            driver_first: play
                && driver == vk::DriverId::MESA_RADV
                && !platform::replay_cache_only(),
        }
    }

    pub(in crate::gpu) fn driver_first(&self) -> bool {
        self.driver_first && !self.verify.load(Ordering::Acquire)
    }

    pub fn verified_domain(&self, domain: &[u8; 32]) -> io::Result<Option<usize>> {
        self.store.verified(domain)
    }

    /// Call before guest execution, between fully drained preparation passes.
    pub fn begin_verification(&self) -> io::Result<DomainVerification<'_>> {
        if self.driver != vk::DriverId::MESA_RADV {
            return Err(io::Error::other(
                "no self-contained pipeline cache proof for this driver",
            ));
        }
        let mut slot = self.witnesses.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_some() {
            return Err(io::Error::other(
                "driver domain verification already active",
            ));
        }
        let witnesses = Arc::new(Mutex::new(qualification::Witnesses::default()));
        *slot = Some(witnesses.clone());
        self.verify.store(true, Ordering::Release);
        Ok(DomainVerification {
            owner: self,
            witnesses,
        })
    }

    pub(super) fn end_verification(&self) {
        let mut slot = self.witnesses.lock().unwrap_or_else(|e| e.into_inner());
        self.verify.store(false, Ordering::Release);
        *slot = None;
    }

    pub(in crate::gpu) fn shaders<'a, 's>(
        &'a self,
        device: &'a ash::Device,
        stages: impl IntoIterator<Item = (vk::ShaderStageFlags, &'s [u32])>,
    ) -> Result<Job<'a>, vk::Result> {
        self.job(device, &shader_bucket(stages))
    }

    pub(in crate::gpu) fn job<'a>(
        &'a self,
        device: &'a ash::Device,
        key: &[u8; 32],
    ) -> Result<Job<'a>, vk::Result> {
        if self.verify.load(Ordering::Acquire) {
            let witnesses = self
                .witnesses
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .ok_or(vk::Result::ERROR_INITIALIZATION_FAILED)?;
            let shard =
                ArtifactCache::open(device.clone(), self.store.clone(), *key, Some(witnesses))?;
            return Ok(Job {
                owner: self,
                key: *key,
                slot: None,
                shard: Some(Arc::new(shard)),
            });
        }
        let slot = {
            let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
            active.entry(*key).or_default().clone()
        };
        let mut job = Job {
            owner: self,
            key: *key,
            slot: Some(slot),
            shard: None,
        };
        let mut guard = job
            .slot
            .as_ref()
            .unwrap()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let shard = if let Some(s) = guard.upgrade() {
            if s.device.handle() != device.handle() {
                return Err(vk::Result::ERROR_INITIALIZATION_FAILED);
            }
            s
        } else {
            let s = Arc::new(ArtifactCache::open(
                device.clone(),
                self.store.clone(),
                *key,
                None,
            )?);
            *guard = Arc::downgrade(&s);
            s
        };
        job.shard = Some(shard);
        drop(guard);
        Ok(job)
    }
}

pub(in crate::gpu) struct Job<'a> {
    owner: &'a DeviceArtifacts,
    key: [u8; 32],
    slot: Option<Arc<Slot>>,
    shard: Option<Arc<ArtifactCache>>,
}
impl Job<'_> {
    pub(in crate::gpu) fn cache(&self) -> &PipelineCache {
        self.shard.as_ref().unwrap().cache()
    }
}
impl Drop for Job<'_> {
    fn drop(&mut self) {
        // Serialize only seed/retirement for this bucket. Otherwise a new
        // worker could load old data while the last worker publishes.
        let Some(slot) = self.slot.take() else {
            return;
        };
        let guard = slot.lock().unwrap_or_else(|e| e.into_inner());
        drop(self.shard.take());
        drop(guard);
        let mut active = self.owner.active.lock().unwrap_or_else(|e| e.into_inner());
        if Arc::strong_count(&slot) == 2 {
            active.remove(&self.key);
        }
        drop(slot);
    }
}
