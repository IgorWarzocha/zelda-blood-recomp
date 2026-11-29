//! Shared device lifetime, fault verdict and final physical teardown.
use crate::{
    Error,
    gpu::{
        fence::Timeline,
        game::{
            buffer_pool::BufferPool,
            graphics::{retained_heap::resident::ResidentHeap, texture::pool::Pool},
            memory_budget::CapacitySamples,
        },
        instance::Loaded,
        logical::Logical,
    },
};
use ash::vk;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub(in crate::gpu::game) struct DeviceLifetime {
    pub loaded: Arc<Loaded>,
    pub logical: Arc<Logical>,
    pub timeline: Arc<Timeline>,
    surface: Mutex<Option<vk::SurfaceKHR>>,
    pub faulted: Arc<AtomicBool>,
    parent: Option<Arc<DeviceLifetime>>,
    pub(super) accepted: AtomicU64,
    pub(super) observed: AtomicU64,
    pub owner: u64,
    pub idle_proven: AtomicBool,
    pub(in crate::gpu::game) buffer_pool: Mutex<BufferPool>,
    pub(in crate::gpu::game) capacity_samples: Arc<CapacitySamples>,
    pub(in crate::gpu::game) image_pool: Arc<Mutex<Pool>>,
    pub(in crate::gpu::game) resident_descriptors: Mutex<std::sync::Weak<ResidentHeap>>,
}
impl DeviceLifetime {
    pub(in crate::gpu::game) fn check_device_faults(&self) -> Result<(), Error> {
        if let Some(monitor) = &self.logical.device_fault {
            if let Err(error) = monitor.check(&self.logical.device) {
                self.faulted.store(true, Ordering::Release);
                return Err(error);
            }
        }
        if self.faulted.load(Ordering::Acquire) {
            Err(Error::Device)
        } else {
            Ok(())
        }
    }

    pub(in crate::gpu::game) fn check_device_faults_strict(&self) -> Result<(), Error> {
        if let Some(monitor) = &self.logical.device_fault {
            if let Err(error) = monitor.check_strict(&self.logical.device) {
                self.faulted.store(true, Ordering::Release);
                return Err(error);
            }
        }
        if self.faulted.load(Ordering::Acquire) {
            Err(Error::Device)
        } else {
            Ok(())
        }
    }

    #[inline]
    pub(in crate::gpu::game) fn check_device_faults_fast(&self) -> Result<(), Error> {
        if self.faulted.load(Ordering::Acquire) {
            return self.check_device_faults_strict();
        }
        if let Some(monitor) = &self.logical.device_fault
            && monitor.is_faulted()
        {
            self.faulted.store(true, Ordering::Release);
            return monitor.check_cached();
        }
        Ok(())
    }

    #[inline]
    pub(in crate::gpu::game) fn is_faulted(&self) -> bool {
        self.faulted.load(Ordering::Acquire)
            || self
                .logical
                .device_fault
                .as_ref()
                .is_some_and(|m| m.is_faulted())
    }

    pub fn new(
        loaded: Arc<Loaded>,
        logical: Arc<Logical>,
        timeline: Arc<Timeline>,
        surface: vk::SurfaceKHR,
    ) -> Self {
        Self {
            loaded,
            logical,
            timeline,
            surface: Mutex::new(Some(surface)),
            faulted: Arc::new(AtomicBool::new(false)),
            parent: None,
            accepted: AtomicU64::new(0),
            observed: AtomicU64::new(0),
            owner: NEXT_OWNER.fetch_add(1, Ordering::Relaxed),
            idle_proven: AtomicBool::new(false),
            buffer_pool: Mutex::new(Default::default()),
            capacity_samples: Arc::default(),
            image_pool: Arc::new(Mutex::new(Default::default())),
            resident_descriptors: Mutex::new(std::sync::Weak::new()),
        }
    }
    pub(in crate::gpu::game) fn presentation_peer(
        parent: Arc<Self>,
        timeline: Arc<Timeline>,
        surface: vk::SurfaceKHR,
    ) -> Self {
        let mut peer = Self::new(
            parent.loaded.clone(),
            parent.logical.clone(),
            timeline,
            surface,
        );
        peer.faulted = parent.faulted.clone();
        peer.image_pool = parent.image_pool.clone();
        peer.capacity_samples = parent.capacity_samples.clone();
        peer.parent = Some(parent);
        peer
    }

    pub(in crate::gpu::game) fn is_presentation_peer(&self) -> bool {
        self.parent.is_some()
    }

    pub fn destroy_surface(&self) {
        if let Some(surface) = self
            .surface
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
            && surface != vk::SurfaceKHR::null()
        {
            self.loaded.destroy_surface(surface);
        }
    }

    pub(in crate::gpu::game) fn exchange_surface(&self, next: vk::SurfaceKHR) -> vk::SurfaceKHR {
        let mut slot = self.surface.lock().unwrap_or_else(|p| p.into_inner());
        let old = match slot.take() {
            Some(surface) if surface != vk::SurfaceKHR::null() => surface,
            _ => vk::SurfaceKHR::null(),
        };
        if next != vk::SurfaceKHR::null() {
            *slot = Some(next);
        }
        old
    }
}
impl Drop for DeviceLifetime {
    fn drop(&mut self) {
        if !self.idle_proven.load(Ordering::Acquire)
            && unsafe { self.logical.device.device_wait_idle() }.is_err()
        {
            let buffers = self
                .buffer_pool
                .get_mut()
                .unwrap_or_else(|p| p.into_inner());
            std::mem::forget(std::mem::take(buffers));
            std::mem::forget(self.image_pool.clone());
            self.abandon_device();
            return;
        }
        self.buffer_pool
            .get_mut()
            .unwrap_or_else(|p| p.into_inner())
            .destroy(&self.logical.device);
        if self.parent.is_none() {
            self.image_pool
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .destroy(&self.logical.device);
        }
        self.timeline.destroy(&self.logical.device);
        self.destroy_surface();
        if self.parent.is_some() {
            return;
        }
        if self.logical.destroy() {
            unsafe { self.loaded.instance().destroy_instance(None) };
        } else {
            self.abandon_device();
        }
    }
}

impl DeviceLifetime {
    fn abandon_device(&self) {
        std::mem::forget(self.logical.clone());
        std::mem::forget(self.loaded.clone());
    }
}

static NEXT_OWNER: AtomicU64 = AtomicU64::new(1);
