//! Preparation borrows admitted pool, descriptor and buffer choices without
//! the renderer owner. Mutable CPU authority remains the original shared proof.
use super::*;
use std::{cell::Cell, sync::Arc};

pub(in crate::graphics) struct ReadResources {
    owner: ReadOwners,
    buffers: Arc<BufferDirectory>,
    captures: Cell<usize>,
}

/// A nominated pointer and its original SDK buffer bounds. Retained candidates
/// still carry read-only status; this is not renewed CPU authority.
pub(in crate::graphics) struct PointerRange {
    pub(in crate::graphics) pointer: u64,
    pub(in crate::graphics) base: u64,
    pub(in crate::graphics) size: u64,
    pub(in crate::graphics) retained: bool,
}

impl ReadResources {
    pub(in crate::graphics) fn new(owner: ReadOwners, buffers: Arc<BufferDirectory>) -> Self {
        Self {
            owner,
            buffers,
            captures: Cell::new(0),
        }
    }

    pub(in crate::graphics) fn descriptor_scope(&self) -> &Arc<DescriptorScope> {
        &self.owner.scope
    }

    pub(in crate::graphics) fn captures(&self) -> usize {
        self.captures.get()
    }

    fn capture<T>(
        &self,
        read: impl FnOnce(&ReadOwners) -> Result<T, BootFault>,
    ) -> Result<T, BootFault> {
        self.captures.set(self.captures.get() + 1);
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

    pub fn texture_descriptors(
        &self,
        pool: &DescriptorPool,
    ) -> Result<Vec<(u32, DescriptorTexture)>, BootFault> {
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
        self.capture(|r| Ok(witness.current(r, &self.buffers)))
            .unwrap_or(false)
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
        self.capture(|r| r.buffer_owner(&self.buffers, ptr, witness))
    }

    pub fn select_pointer(
        &self,
        history: &mut PointerHistory,
        at: u64,
        fresh: Option<u64>,
    ) -> Result<Option<(u64, bool)>, BootFault> {
        self.capture(|r| Ok(history.select(r, &self.buffers, at, fresh)))
    }

    /// Only direct tables may batch selection: a chained consumer can update
    /// the history between rows, so batching it would change FIFO semantics.
    pub fn direct_pointers(
        &self,
        history: &mut PointerHistory,
        rows: &[(u64, Option<u64>)],
        witness: &mut PointerWitness,
    ) -> Result<Vec<PointerRange>, BootFault> {
        if rows.len() > 64 {
            return Err(fault((
                "NVN direct pointer admission exceeds 64 rows",
                rows.len(),
            )));
        }
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        self.capture(|r| {
            let mut admitted = Vec::with_capacity(rows.len());
            for &(at, fresh) in rows {
                let Some((pointer, retained)) = history.select(r, &self.buffers, at, fresh) else {
                    continue;
                };
                if pointer == 0 {
                    continue;
                }
                // Preserve original owner lookup and witness effects even for
                // missing buffers. Window expansion happens after this visit.
                let Some((base, size)) = r.buffer_owner(&self.buffers, pointer, witness)? else {
                    continue;
                };
                admitted.push(PointerRange {
                    pointer,
                    base,
                    size,
                    retained,
                });
            }
            Ok(admitted)
        })
    }
}
