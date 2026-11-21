//! Admission lends the original pool geometry and mapping revocation proof.
use super::*;

#[derive(Clone)]
pub(in crate::graphics::guest_memory) struct ReadPools {
    index: Arc<Index>,
    pub(super) buffers: buffers::Shared,
    pub(in crate::graphics::guest_memory) mapping: super::super::descriptor::GenerationStamp,
}

impl std::ops::Deref for ReadPools {
    type Target = Index;
    fn deref(&self) -> &Index {
        &self.index
    }
}

impl Pools {
    pub(in crate::graphics::guest_memory) fn reader(&self) -> ReadPools {
        ReadPools {
            index: self.index.clone(),
            buffers: self.buffers.clone(),
            mapping: self.descriptor_map.stamp(),
        }
    }
}
