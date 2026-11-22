//! Read only the original recorded or inherited binding slots consumed by a plan.
use super::*;

/// Slots not written by either admitted owner have the canonical binding
/// defaults. Include deferred writes: the projection resolves their words.
#[derive(Clone, Copy)]
pub(in crate::graphics) struct BindingWrites {
    pub buffers: u64,
    pub image: u32,
    pub textures: u128,
    pub samplers: u128,
    pub roots: [u64; 8],
}

pub(in crate::graphics) trait BindingRead {
    fn writes(&self) -> Option<BindingWrites> {
        None
    }

    fn uniform(&self, slot: usize) -> Result<Range, BootFault>;
    fn storage(&self, slot: usize) -> Result<Range, BootFault>;
    fn texture(&self, slot: usize) -> Result<u64, BootFault>;
    fn sampler(&self, slot: usize) -> Result<u64, BootFault>;
    fn image(&self, slot: usize) -> Result<u64, BootFault>;
    fn root(&self, bank: usize, word: usize) -> Result<u32, BootFault>;
}

impl BindingRead for Bindings {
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
