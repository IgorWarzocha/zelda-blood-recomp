//! A qualified material lends consumed ordinal tables across executable combinations.
//! Targets and current selection authority remain with the calling material.
use super::*;
use crate::Error;
use std::sync::atomic::Ordering;

#[derive(Clone)]
pub struct GraphicsHeapBindingProduct(pub(super) Arc<Product>);
pub(super) struct Product {
    pub heap: Arc<resident::ResidentHeap>,
    pub arrays: Vec<GraphicsHeapArray>,
    pub bindings: Box<[Address]>,
    pub private_bytes: u64,
}
pub(super) struct Address {
    pub binding: u32,
    pub kind: vk::DescriptorType,
    pub operand: super::OrdinalOperand,
}
impl GraphicsHeapBindingProduct {
    pub fn allocation_bytes(&self) -> u64 {
        self.0.private_bytes
    }
    pub fn metadata_bytes(&self) -> usize {
        std::mem::size_of::<Product>()
            + 2 * std::mem::size_of::<usize>()
            + self.0.arrays.capacity() * std::mem::size_of::<GraphicsHeapArray>()
            + std::mem::size_of_val(self.0.bindings.as_ref())
            + self
                .0
                .bindings
                .iter()
                .filter_map(|binding| binding.operand.values.as_ref())
                .map(|words| std::mem::size_of_val(&**words) + 2 * std::mem::size_of::<usize>())
                .sum::<usize>()
    }
    pub fn visit_metadata(&self, visit: &mut dyn FnMut(usize, usize, usize) -> bool) {
        if !visit(Arc::as_ptr(&self.0) as usize, self.metadata_bytes(), 0) {
            return;
        }
        for array in &self.0.arrays {
            array.visit_metadata(visit);
        }
    }
}
impl RetainedDevice {
    /// Admit one immutable material's supplied rows. A capacity miss returns
    /// None before selecting a private whole-launch heap; the caller composes
    /// that explicit fallback with all original rows and target owners.
    pub fn graphics_heap_binding_product(
        &self,
        plan: &GraphicsHeapPlan,
        extents: &[(u32, u32)],
        rows: &[(u32, u32, &HeapDescriptor)],
        arrays: &[(u32, GraphicsHeapArray)],
        complete: &[(u32, &GraphicsHeapBindingArray)],
    ) -> Result<Option<GraphicsHeapBindingProduct>, Error> {
        if !Arc::ptr_eq(&self.owner, &plan.0.owner) || self.owner.faulted.load(Ordering::Acquire) {
            return Err(Error::Device);
        }
        indexed::Indexed::product(self, plan, extents, rows, arrays, complete)
    }

    /// Compose only original successful table products. Each schema binding
    /// must have one supplier on the same physical resident heap. Mixed or
    /// omitted suppliers retain the caller's complete admission fallback.
    pub fn graphics_heap_composed_snapshot(
        &self,
        plan: &GraphicsHeapPlan,
        products: &[GraphicsHeapBindingProduct],
    ) -> Result<Option<GraphicsHeapSnapshot>, Error> {
        if !Arc::ptr_eq(&self.owner, &plan.0.owner) || self.owner.faulted.load(Ordering::Acquire) {
            return Err(Error::Device);
        }
        Ok(indexed::Indexed::compose(plan, products)?
            .map(|indexed| GraphicsHeapSnapshot::from_indexed(plan.clone(), indexed)))
    }
}
