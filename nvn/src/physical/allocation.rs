//! All slices of one buffer share its exact lease. A weak owner charges that
//! lease without retaining it, other leases in its block, or byte authority.
use super::*;
use std::sync::Weak;

#[derive(Clone)]
pub struct AllocationWitness {
    owner: Weak<crate::allocation::Buffer>,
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
            owner: Arc::downgrade(&self.span.buffer),
            bytes: self.span.buffer.memory.bytes,
        }
    }
}
