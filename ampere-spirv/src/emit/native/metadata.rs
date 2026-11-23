//! Immutable runtime-owned metadata, distinct from guest memory and fault writes.
use super::*;

pub(super) struct Readers {
    word: u32,
    pair: u32,
    readonly: BTreeMap<u32, u32>,
}

impl Readers {
    pub(super) fn declare(module: &mut Module, uint: u32, uint64: u32) -> Self {
        let word = module.type_readonly_physical_block(uint);
        let pair = module.type_readonly_physical_block(uint64);
        Self {
            word,
            pair,
            readonly: BTreeMap::from([(uint, word), (uint64, pair)]),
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
    /// The caller proves private, immutable bytes for this invocation.
    pub(super) fn native_readonly_data(&mut self, ty: u32, address: u32, alignment: u32) -> u32 {
        let block = self
            .native
            .as_ref()
            .unwrap()
            .metadata
            .readonly
            .get(&ty)
            .copied();
        let block = block.unwrap_or_else(|| {
            let block = self.module.type_readonly_physical_block(ty);
            self.native
                .as_mut()
                .unwrap()
                .metadata
                .readonly
                .insert(ty, block);
            block
        });
        let base = self.module.with_id(120, block, &[address]);
        let pointer = self.module.type_pointer(5349, ty);
        let pointer = self.module.access_chain(pointer, base, &[self.zero]);
        self.native_global_load(ty, pointer, alignment, None)
    }
}
