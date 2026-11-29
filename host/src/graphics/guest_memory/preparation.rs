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

    pub(in crate::graphics) fn descriptor_scope(&self) -> &Arc<DescriptorScope> {
        &self.owner.scope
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

    pub fn descriptor_stamp(&self, pool: &DescriptorPool) -> Result<DescriptorStamp, BootFault> {
        self.capture(|r| Ok(r.descriptor_stamp(pool)))
    }

    pub fn descriptor_witness(
        &self,
        pool: &DescriptorPool,
    ) -> Result<DescriptorWitness, BootFault> {
        self.capture(|r| Ok(r.descriptor_witness(pool)))
    }

    pub fn descriptor_slot_witness(
        &self,
        pool: &DescriptorPool,
        index: u32,
    ) -> Result<Option<DescriptorWitness>, BootFault> {
        self.capture(|r| r.descriptor_slot_witness(pool, index))
    }

    pub fn descriptor_slot_bucket_witness(
        &self,
        pool: &DescriptorPool,
        index: u32,
    ) -> Result<Option<DescriptorWitness>, BootFault> {
        self.capture(|r| r.descriptor_slot_bucket_witness(pool, index))
    }

    pub fn descriptor_class_witness(
        &self,
        pool: &DescriptorPool,
        class: u8,
    ) -> Result<Option<DescriptorWitness>, BootFault> {
        self.capture(|r| Ok(r.descriptor_class_witness(pool, class)))
    }

    pub fn descriptor_usage_class_mask(usage: shader::native::ImageUse) -> Option<u16> {
        ReadOwners::descriptor_usage_class_mask(usage)
    }

    pub fn texture_descriptor(
        &self,
        pool: &DescriptorPool,
        index: u32,
        image: bool,
    ) -> Result<Option<DescriptorTexture>, BootFault> {
        self.capture(|r| r.texture_descriptor(pool, index, image))
    }

    pub fn sampler_descriptor(
        &self,
        pool: &DescriptorPool,
        index: u32,
    ) -> Result<Option<[u8; 44]>, BootFault> {
        self.capture(|r| r.sampler_descriptor(pool, index))
    }

    pub fn texture_pages(&self, pool: &DescriptorPool) -> Result<Vec<TexturePage>, BootFault> {
        self.capture(|r| Ok(r.texture_pages(pool)))
    }

    pub fn sampler_descriptors(
        &self,
        pool: &DescriptorPool,
    ) -> Result<Vec<(u32, [u8; 44])>, BootFault> {
        self.capture(|r| Ok(r.sampler_descriptors(pool)))
    }

    pub fn unregistered_tic_zero(&self, pool: &DescriptorPool) -> Result<Option<u64>, BootFault> {
        self.capture(|r| r.unregistered_tic_zero(pool))
    }
}
