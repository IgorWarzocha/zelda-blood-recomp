//! Immutable runtime-owned metadata, distinct from guest memory and fault writes.
use super::*;

pub(super) struct Readers {
    word: u32,
    pair: u32,
}

impl Readers {
    pub(super) fn declare(module: &mut Module, uint: u32, uint64: u32) -> Self {
        Self {
            word: module.type_readonly_physical_block(uint),
            pair: module.type_readonly_physical_block(uint64),
        }
    }
}

impl Gen {
    pub(super) fn native_metadata32(&mut self, address: u32) -> u32 {
        let n = self.native.as_ref().unwrap();
        let block = self.module.with_id(120, n.metadata.word, &[address]);
        let pointer = self.module.access_chain(n.ptr32, block, &[self.zero]);
        self.module.load_aligned(self.uint_ty, pointer, 4)
    }

    pub(super) fn native_metadata64(&mut self, address: u32) -> u32 {
        let n = self.native.as_ref().unwrap();
        let block = self.module.with_id(120, n.metadata.pair, &[address]);
        let pointer = self.module.access_chain(n.ptr64, block, &[self.zero]);
        self.module.load_aligned(n.uint64, pointer, 8)
    }
}
