//! A weak allocation identity can account for cache storage without keeping it
//! resident or allowing a consumer to access it after its real owners retire.
use super::*;
use crate::allocation::Block;
use std::sync::Weak;

#[derive(Clone)]
pub struct AllocationWitness {
    owner: Weak<Block>,
    bytes: u64,
}
impl AllocationWitness {
    pub fn identity(&self) -> usize {
        self.owner.as_ptr() as usize
    }
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
    pub fn has_owner(&self) -> bool {
        self.owner.strong_count() != 0
    }
}
impl PhysicalSlice {
    pub fn allocation_witness(&self) -> AllocationWitness {
        AllocationWitness {
            owner: Arc::downgrade(&self.span.buffer.memory.block),
            bytes: self.span.buffer.memory.block.bytes,
        }
    }
}
