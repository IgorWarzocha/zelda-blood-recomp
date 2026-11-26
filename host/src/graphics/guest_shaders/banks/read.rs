//! Read only the original recorded or inherited binding slots consumed by a plan.
use super::*;
use std::sync::Weak;

/// Queue buffer tables are mutable only by replacing their Arc storage.
/// The local table and write mask identify its exact immutable overlay.
/// These identities describe binding values, not guest bytes.
#[derive(Clone, Copy)]
pub(in crate::graphics) struct BufferOwners<'a> {
    pub local: Option<(u64, &'a Arc<Bindings>)>,
    pub uniform: Option<&'a Arc<()>>,
    pub storage: Option<&'a Arc<()>>,
}

pub(in crate::graphics) struct BufferProof {
    local: Option<(u64, Weak<Bindings>)>,
    uniform: Option<Weak<()>>,
    storage: Option<Weak<()>>,
}

impl BufferOwners<'_> {
    pub const fn uniform_bit(index: usize) -> u64 {
        1 << (1 + index)
    }

    pub const fn storage_bit(index: usize) -> u64 {
        1 << (19 + index)
    }

    pub fn retain(self) -> BufferProof {
        BufferProof {
            local: self
                .local
                .map(|(mask, owner)| (mask, Arc::downgrade(owner))),
            uniform: self.uniform.map(Arc::downgrade),
            storage: self.storage.map(Arc::downgrade),
        }
    }

    pub fn matches(self, proof: &BufferProof) -> bool {
        fn same<T>(current: Option<&Arc<T>>, prior: Option<&Weak<T>>) -> bool {
            current.map(Arc::as_ptr) == prior.map(Weak::as_ptr)
        }
        self.local.map(|(mask, owner)| (mask, Arc::as_ptr(owner)))
            == proof
                .local
                .as_ref()
                .map(|(mask, owner)| (*mask, Weak::as_ptr(owner)))
            && same(self.uniform, proof.uniform.as_ref())
            && same(self.storage, proof.storage.as_ref())
    }
}

pub(in crate::graphics) trait BindingRead {
    fn sparse_tables(&self) -> bool {
        false
    }
    /// This indexes the original UBO/SSBO binding mask.
    /// Unsupported owners still read their exact original range slots.
    fn buffer_owners(&self, _consumed: u64) -> Option<BufferOwners<'_>> {
        None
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
        TableSources::new(table, (0, self), (consumed, self), false)
    }

    fn buffer_owners(&self, consumed: u64) -> Option<BufferOwners<'_>> {
        Some(self.inherited_buffers(consumed))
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

impl Bindings {
    pub(in crate::graphics) fn inherited_buffers(&self, consumed: u64) -> BufferOwners<'_> {
        BufferOwners {
            local: None,
            uniform: (consumed & (((1u64 << 18) - 1) << 1) != 0).then(|| self.ubo.version()),
            storage: (consumed & (((1u64 << 16) - 1) << 19) != 0).then(|| self.ssbo.version()),
        }
    }
}
