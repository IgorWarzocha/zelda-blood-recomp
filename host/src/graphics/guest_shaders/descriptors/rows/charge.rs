//! Byte charges follow the immutable row owner, not each group borrowing it.
use super::*;
use nvn::metadata::{arc, tree};
use std::mem::size_of;

impl Descriptors<CheckedView> {
    pub(in crate::graphics::guest_shaders) fn private_bytes(&self) -> usize {
        self.sampler_uses.private_bytes()
            + self.images.capacity() * size_of::<Group<CheckedView>>()
            + self
                .images
                .iter()
                .map(|g| {
                    g.declaration.instructions.capacity() * size_of::<u32>()
                        + if g.elements.catalogue_owner().is_none() {
                            tree::<u32, (CheckedView, u32)>(g.elements.len())
                                + g.sampler_views.get().map_or(0, arc)
                        } else {
                            0
                        }
                })
                .sum::<usize>()
    }
}
