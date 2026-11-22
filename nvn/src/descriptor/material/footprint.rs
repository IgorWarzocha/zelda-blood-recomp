//! Diagnostic borrowing of retained metadata allocations. Referenced resource
//! storage is excluded; opaque container payload is separate from capacities.
use super::*;
use std::mem::{size_of, size_of_val};
const ARC: usize = 2 * size_of::<usize>();
impl DescriptorMaterial {
    /// Visit contiguous metadata capacities and opaque container payload.
    /// Return false to skip an allocation identity already counted by the caller.
    pub fn visit_metadata(&self, visit: &mut impl FnMut(usize, usize, usize) -> bool) {
        material(&self.0, visit);
    }
}
pub(super) fn material(value: &Arc<Material>, visit: &mut impl FnMut(usize, usize, usize) -> bool) {
    let bytes = size_of::<Material>()
        + ARC
        + size_of_val(value.descriptors.as_ref())
        + size_of_val(value.binding_ids.as_ref())
        + size_of_val(value.samplers.as_ref())
        + size_of_val(value.arrays.as_ref())
        + value.textures.segment_bytes()
        + value.buffers.capacity() * size_of::<PhysicalUse>()
        + value
            .ordinals
            .as_ref()
            .map_or(0, |ids| size_of_val(ids.as_ref()));
    if !visit(
        Arc::as_ptr(value) as usize,
        bytes,
        value.sparse.len() * size_of::<u32>(),
    ) {
        return;
    }
    value.products.visit_metadata(visit);
    value.textures.visit_metadata(visit);
    super::super::heap::visit_singletons(&value.descriptors, visit);
    for group in value.samplers.iter() {
        group.visit_metadata(visit);
    }
    for group in value.arrays.iter() {
        group.visit_metadata(visit);
    }
    heap::visit(&value.heap_arrays, visit);
    visit(
        value.surfaces.as_ptr() as usize,
        size_of_val(value.surfaces.as_ref()) + ARC,
        0,
    );
    if let Some(ordered) = &value.ordered {
        let resolved = ordered.resolved.lock().unwrap();
        let (cache_bytes, cache_payload) = resolved.metadata_payload();
        let bytes = cache_bytes
            + size_of::<Ordered>()
            + size_of_val(ordered.groups.as_ref())
            + (ordered.slots.capacity() + ordered.mandatory.capacity()) * size_of::<usize>();
        visit(
            ordered.as_ref() as *const Ordered as usize,
            bytes,
            cache_payload + ordered.counts.len() * (size_of::<u32>() + size_of::<usize>()),
        );
        visit(
            ordered.mandatory_surfaces.as_ptr() as usize,
            size_of_val(ordered.mandatory_surfaces.as_ref()) + ARC,
            0,
        );
        for group in ordered.groups.iter() {
            group.visit_metadata(visit);
        }
        resolved.visit_metadata(visit);
    }
}
