//! Private qualification arrays; shared catalogue key arrays stay shared.
use super::*;
use nvn::metadata::{arc, tree};
use std::mem::size_of;
const ARC: usize = 2 * size_of::<usize>();
impl Plan {
    pub(in crate::graphics::guest_shaders::resident) fn private_bytes(&self) -> usize {
        size_of::<Self>()
            + ARC
            + self.picks.capacity() * size_of::<Pick>()
            + self
                .picks
                .iter()
                .map(|p| p.groups.capacity() * size_of::<usize>())
                .sum::<usize>()
            + tree::<usize, BTreeSet<u32>>(self.fixed.len())
            + self
                .fixed
                .values()
                .map(|s| tree::<u32, ()>(s.len()))
                .sum::<usize>()
            + tree::<usize, ()>(self.whole.len())
            + tree::<BankWord, ()>(self.dependencies.len())
    }
}
impl Selector {
    pub(in crate::graphics::guest_shaders::resident) fn private_bytes(
        &self,
        descriptors: &super::super::super::descriptors::Descriptors<CheckedView>,
    ) -> usize {
        size_of::<Self>()
            + ARC
            + self.groups.capacity() * size_of::<GroupSlots>()
            + self.fixed.capacity() * size_of::<usize>()
            + self
                .groups
                .iter()
                .zip(&descriptors.images)
                .filter(|(_, group)| group.elements.catalogue_owner().is_none())
                .map(|(slots, _)| arc(&slots.keys))
                .sum::<usize>()
    }
}
