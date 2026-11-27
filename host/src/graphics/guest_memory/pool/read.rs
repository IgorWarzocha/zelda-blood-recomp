//! Admission lends the original pool geometry and mapping revocation proof.
use super::*;

#[derive(Clone)]
pub(in crate::graphics::guest_memory) struct ReadPools {
    index: Arc<Index>,
    pub(in crate::graphics::guest_memory) mapping: super::super::descriptor::GenerationStamp,
}

impl std::ops::Deref for ReadPools {
    type Target = Index;
    fn deref(&self) -> &Index {
        &self.index
    }
}

/// A borrowed pool index and its original mapping revision. Detached users
/// still hold a live metadata loan while constructing shared geometry.
#[derive(Clone, Copy)]
pub(in crate::graphics::guest_memory) struct GeometryPools<'a> {
    pub index: &'a Index,
    pub revision: u64,
}

impl ReadPools {
    pub fn geometry(&self) -> GeometryPools<'_> {
        GeometryPools {
            index: self,
            revision: self.mapping.number,
        }
    }
}

impl Pools {
    pub fn geometry(&self) -> GeometryPools<'_> {
        GeometryPools {
            index: self,
            revision: self.descriptor_map.number(),
        }
    }

    pub(in crate::graphics::guest_memory) fn reader(&self) -> ReadPools {
        ReadPools {
            index: self.index.clone(),
            mapping: self.descriptor_map.stamp(),
        }
    }
}
