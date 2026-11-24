//! Observe only already-consumed binding slots and direct material rows.
use super::*;
use crate::graphics::guest_memory::lineage;

pub(super) fn capture(
    source: &n::Source,
    bindings: &dyn BindingRead,
    consumed: u64,
    material: &resident::Material,
) {
    if !lineage::enabled() {
        return;
    }
    let source = source.identity();
    if !lineage::selected(&source) {
        return;
    }
    for (role, slots, shift) in [("uniform", 18, 1), ("storage", 16, 19)] {
        for slot in 0..slots {
            if consumed & (1u64 << (shift + slot)) == 0 {
                continue;
            }
            let range = if role == "uniform" {
                bindings.uniform(slot)
            } else {
                bindings.storage(slot)
            };
            if let Ok(range) = range {
                lineage::binding(source, role, slot, range.address, range.size);
            }
        }
    }
    for group in &material.descriptors.images {
        // A catalogue is an inventory of alternatives, not a selected image.
        // Leave that selection to the actual native access-point evidence.
        if group.elements.catalogue().is_some() {
            continue;
        }
        for row in group.elements.values().take(32) {
            if let (pools::CheckedView::Image(view), _) = row {
                view.trace_selected(&source, group.declaration.binding);
            }
        }
    }
}
