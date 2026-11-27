//! Read only the original recorded or inherited binding slots consumed by a plan.
use super::tables::OwnerProof;
use super::*;

/// Queue buffer tables are mutable only by replacing their Arc storage.
/// Each selected table and mask identify an exact immutable operand source.
/// These identities describe binding values, not guest bytes.
pub(in crate::graphics) struct BufferOwners<'a> {
    uniform: TableSources<'a>,
    storage: TableSources<'a>,
}

pub(in crate::graphics) struct BufferProof {
    uniform: OwnerProof,
    storage: OwnerProof,
}

impl<'a> BufferOwners<'a> {
    pub fn new(input: &'a dyn BindingRead, consumed: u64) -> Self {
        let uniform = (consumed >> 1) & ((1 << 18) - 1);
        let storage = (consumed >> 19) & ((1 << 16) - 1);
        Self {
            uniform: input.table_sources(BindingTable::Uniform, u128::from(uniform), false),
            storage: input.table_sources(BindingTable::Storage, u128::from(storage), false),
        }
    }

    pub const fn uniform_bit(index: usize) -> u64 {
        1 << (1 + index)
    }

    pub const fn storage_bit(index: usize) -> u64 {
        1 << (19 + index)
    }

    pub fn retain(&self) -> BufferProof {
        BufferProof {
            uniform: self.uniform.retain(),
            storage: self.storage.retain(),
        }
    }

    pub fn matches(&self, proof: &BufferProof) -> bool {
        self.uniform.same(&proof.uniform) && self.storage.same(&proof.storage)
    }
}

pub(in crate::graphics) trait BindingRead {
    fn sparse_tables(&self) -> bool {
        false
    }
    fn table_sources(&self, table: BindingTable, consumed: u128, sparse: bool) -> TableSources<'_>;
    fn deferred_words(
        &self,
        _table: BindingTable,
        _count: u8,
        _visit: &mut dyn FnMut(usize, Option<u64>),
    ) {
    }

    fn uniform(&self, slot: usize) -> Result<Range, BootFault>;
    fn storage(&self, slot: usize) -> Result<Range, BootFault>;
    fn texture(&self, slot: usize) -> Result<u64, BootFault>;
    fn sampler(&self, slot: usize) -> Result<u64, BootFault>;
    fn image(&self, slot: usize) -> Result<u64, BootFault>;
    fn root(&self, bank: usize, word: usize) -> Result<u32, BootFault>;
}

impl BindingRead for Bindings {
    fn table_sources(&self, table: BindingTable, consumed: u128, _: bool) -> TableSources<'_> {
        let mut sources = TableSources::default();
        sources.push(table, consumed, self, false);
        sources
    }

    fn uniform(&self, slot: usize) -> Result<Range, BootFault> {
        Ok(self.ubo[slot])
    }
    fn storage(&self, slot: usize) -> Result<Range, BootFault> {
        Ok(self.ssbo[slot])
    }
    fn texture(&self, slot: usize) -> Result<u64, BootFault> {
        Ok(self.textures[slot])
    }
    fn sampler(&self, slot: usize) -> Result<u64, BootFault> {
        Ok(self.samplers[slot])
    }
    fn image(&self, slot: usize) -> Result<u64, BootFault> {
        Ok(self.images[slot])
    }
    fn root(&self, bank: usize, word: usize) -> Result<u32, BootFault> {
        Ok(self.roots[bank][word])
    }
}
