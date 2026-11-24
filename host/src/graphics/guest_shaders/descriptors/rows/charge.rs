//! Byte charges follow the immutable row owner, not each group borrowing it.
use super::*;
use nvn::metadata::{arc, tree};
use std::mem::size_of;
const ARC: usize = 2 * size_of::<usize>();

impl<V> CatalogueRows<V> {
    pub(in crate::graphics::guest_shaders) fn retained_bytes(&self) -> usize {
        size_of::<Self>()
            + ARC
            + self.entries.pages.capacity() * size_of::<Arc<RowPage<V>>>()
            // Reserve the exact upper bound before the lazy class projection.
            // Sharing a catalogue never adds another allocation charge.
            + ARC + self.entries.len() * size_of::<super::super::sampler_uses::ViewClass>()
            + std::mem::size_of_val(self.native_publication.as_ref())
            + ARC
    }
}
impl PackedRows {
    pub(in crate::graphics::guest_shaders) fn retained_bytes(&self) -> usize {
        let values = self.values.lock().unwrap();
        size_of::<Self>()
            + ARC
            + arc(&self.keys)
            + self.policies.as_ref().map_or(0, arc)
            + values.capacity() * size_of::<(u32, Arc<[u8]>)>()
            + values.iter().map(|(_, bytes)| arc(bytes)).sum::<usize>()
    }
}
impl SamplerRows {
    pub(in crate::graphics::guest_shaders) fn retained_bytes(&self) -> usize {
        size_of::<Self>()
            + ARC
            + tree::<u32, super::samplers::SamplerEntry>(self.entries.len())
            + self.modes.capacity() * size_of::<[u8; 3]>()
            + self
                .native
                .iter()
                .filter_map(std::sync::OnceLock::get)
                .map(nvn::SamplerArray::retained_metadata_bytes)
                .sum::<usize>()
    }
}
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
