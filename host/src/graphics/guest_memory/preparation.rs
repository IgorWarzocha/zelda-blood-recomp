//! Capture owned facts under the live resource owner. The submission's metadata
//! lease excludes registration, remapping and retirement until it closes.
use super::*;
use crate::graphics::native_backend::{SharedDevice, lock_device};
use std::cell::Cell;

pub(in crate::graphics) struct ReadResources {
    owner: SharedDevice,
    captures: Cell<usize>,
}

impl ReadResources {
    pub(in crate::graphics) fn new(owner: SharedDevice) -> Self {
        Self {
            owner,
            captures: Cell::new(0),
        }
    }

    pub(in crate::graphics) fn captures(&self) -> usize {
        self.captures.get()
    }

    fn capture<T>(
        &self,
        read: impl FnOnce(&Resources) -> Result<T, BootFault>,
    ) -> Result<T, BootFault> {
        self.captures.set(self.captures.get() + 1);
        let owner = lock_device(&self.owner)?;
        read(&owner.resources)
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

    pub fn texture_descriptor(
        &self,
        pool: &DescriptorPool,
        index: u32,
        image: bool,
    ) -> Result<Option<TextureBinding>, BootFault> {
        self.capture(|r| r.texture_descriptor(pool, index, image))
    }

    pub fn sampler_descriptor(
        &self,
        pool: &DescriptorPool,
        index: u32,
    ) -> Result<Option<[u8; 44]>, BootFault> {
        self.capture(|r| r.sampler_descriptor(pool, index))
    }

    pub fn texture_descriptors(
        &self,
        pool: &DescriptorPool,
    ) -> Result<Vec<(u32, TextureBinding)>, BootFault> {
        self.capture(|r| Ok(r.texture_descriptors(pool)))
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

    pub fn pointer_witness(&self) -> Result<PointerWitness, BootFault> {
        self.capture(|r| Ok(r.pointer_witness()))
    }

    pub fn pointer_current(&self, witness: &PointerWitness) -> bool {
        self.capture(|r| Ok(witness.current(r))).unwrap_or(false)
    }

    pub fn pointer_capture(
        &self,
        at: u64,
        bytes: usize,
        witness: &mut PointerWitness,
    ) -> Result<Option<Vec<u8>>, BootFault> {
        self.capture(|r| r.pointer_capture(at, bytes, witness))
    }

    pub fn buffer_owner(
        &self,
        ptr: u64,
        witness: &mut PointerWitness,
    ) -> Result<Option<(u64, u64)>, BootFault> {
        self.capture(|r| Ok(r.buffer_owner(ptr, witness)))
    }

    pub fn select_pointer(
        &self,
        history: &mut PointerHistory,
        at: u64,
        fresh: Option<u64>,
    ) -> Result<Option<(u64, bool)>, BootFault> {
        self.capture(|r| Ok(history.select(r, at, fresh)))
    }
}
