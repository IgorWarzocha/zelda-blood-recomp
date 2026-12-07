//! Preparation borrows admitted pool, descriptor and buffer choices without
//! the renderer owner. Mutable CPU authority remains the original shared proof.
use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

pub(in crate::graphics) struct ReadResources {
    owner: Arc<ReadOwners>,
    _buffers: Arc<BufferDirectory>,
    captures: AtomicUsize,
}

impl ReadResources {
    pub(in crate::graphics) fn new(owner: ReadOwners, buffers: Arc<BufferDirectory>) -> Self {
        Self {
            owner: Arc::new(owner),
            _buffers: buffers,
            captures: AtomicUsize::new(0),
        }
    }

    pub(in crate::graphics) fn fork(&self) -> Self {
        Self {
            owner: self.owner.clone(),
            _buffers: self._buffers.clone(),
            captures: AtomicUsize::new(0),
        }
    }

    pub(in crate::graphics) fn include_captures(&self, count: usize) {
        self.captures.fetch_add(count, Ordering::Relaxed);
    }

    pub(in crate::graphics) fn storage_descriptor_gen(&self) -> u64 {
        self.owner.storage_generation
    }

    pub(in crate::graphics) fn captures(&self) -> usize {
        self.captures.load(Ordering::Relaxed)
    }

    pub(in crate::graphics) fn issue_plan(&self) -> PlanProjection {
        PlanProjection::new(self.owner.pools.clone(), self.owner.images.clone())
    }

    fn capture<T>(
        &self,
        read: impl FnOnce(&ReadOwners) -> Result<T, BootFault>,
    ) -> Result<T, BootFault> {
        self.captures.fetch_add(1, Ordering::Relaxed);
        read(&self.owner)
    }

    pub fn texture_descriptor(
        &self,
        pool: &DescriptorPool,
        index: u32,
        image: bool,
    ) -> Result<Option<DescriptorTexture>, BootFault> {
        self.capture(|r| r.texture_descriptor(pool, index, image))
    }
}
