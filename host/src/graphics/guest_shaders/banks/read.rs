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
            uniform: if uniform != 0 {
                input.table_sources(BindingTable::Uniform, u128::from(uniform), false)
            } else {
                TableSources::default()
            },
            storage: if storage != 0 {
                input.table_sources(BindingTable::Storage, u128::from(storage), false)
            } else {
                TableSources::default()
            },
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

    pub fn retain_into(&self, proof: &mut BufferProof) {
        self.uniform.retain_into(&mut proof.uniform);
        self.storage.retain_into(&mut proof.storage);
    }

    pub fn matches(&self, proof: &BufferProof) -> bool {
        self.uniform.same(&proof.uniform) && self.storage.same(&proof.storage)
    }

    pub fn uniform(&self, slot: usize) -> Range {
        self.uniform.bindings_for(slot).ubo[slot]
    }

    pub fn storage(&self, slot: usize) -> Range {
        self.storage.bindings_for(slot).ssbo[slot]
    }
}

pub(in crate::graphics) trait BindingRead {
    fn sparse_tables(&self) -> bool {
        false
    }
    fn table_sources(&self, table: BindingTable, consumed: u128, sparse: bool) -> TableSources<'_>;

    fn uniform(&self, slot: usize) -> Result<Range, BootFault>;
    fn storage(&self, slot: usize) -> Result<Range, BootFault>;
    fn texture(&self, slot: usize) -> Result<u64, BootFault>;
    fn sampler(&self, slot: usize) -> Result<u64, BootFault>;
    fn image(&self, slot: usize) -> Result<u64, BootFault>;
}

impl BindingRead for Bindings {
    fn table_sources(&self, table: BindingTable, consumed: u128, _: bool) -> TableSources<'_> {
        let mut sources = TableSources::default();
        sources.push(table, consumed, self, None);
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
}
