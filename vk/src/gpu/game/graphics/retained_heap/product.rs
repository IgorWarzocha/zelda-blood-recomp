//! A qualified material lends consumed ordinal tables across executable combinations.
//! Targets and current selection authority remain with the calling material.
use super::*;
use crate::Error;
use std::sync::{
    OnceLock,
    atomic::{AtomicU64, Ordering},
};

static RETAINED_HOST: AtomicU64 = AtomicU64::new(0);
static RETAINED_HEAP: AtomicU64 = AtomicU64::new(0);

pub(super) struct Retention {
    host: u64,
    heap: u64,
}

impl Retention {
    fn reserve(host: u64, heap: u64) -> Option<Self> {
        let take = |counter: &AtomicU64, bytes, limit| {
            counter
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |old| {
                    old.checked_add(bytes).filter(|&next| next <= limit)
                })
                .is_ok()
        };
        if !take(&RETAINED_HOST, host, 512 << 20) {
            return None;
        }
        if !take(&RETAINED_HEAP, heap, 512 << 20) {
            RETAINED_HOST.fetch_sub(host, Ordering::Relaxed);
            return None;
        }
        Some(Self { host, heap })
    }
}

impl Drop for Retention {
    fn drop(&mut self) {
        RETAINED_HOST.fetch_sub(self.host, Ordering::Relaxed);
        RETAINED_HEAP.fetch_sub(self.heap, Ordering::Relaxed);
    }
}

#[derive(Clone)]
pub struct GraphicsHeapBindingProduct(pub(super) Arc<Product>);
pub(super) struct Product {
    pub heap: Arc<resident::ResidentHeap>,
    pub arrays: Vec<GraphicsHeapArray>,
    pub bindings: Box<[Address]>,
    pub private_bytes: u64,
    pub retention: OnceLock<Option<Retention>>,
}
pub(super) struct Address {
    pub binding: u32,
    pub kind: vk::DescriptorType,
    pub operand: super::OrdinalOperand,
}
impl GraphicsHeapBindingProduct {
    fn allocation_bytes(&self) -> u64 {
        self.0.private_bytes
    }
    fn metadata_bytes(&self) -> usize {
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

    /// Reserve once at the original product. Composed snapshots can outlive
    /// the logical material and carry this same charge, never guest targets.
    pub fn retain(&self, source_metadata_bytes: usize) -> bool {
        self.0
            .retention
            .get_or_init(|| {
                Retention::reserve(
                    (self.metadata_bytes() + source_metadata_bytes) as u64,
                    self.allocation_bytes(),
                )
            })
            .is_some()
    }

    pub(super) fn retained(&self) -> bool {
        self.0.retention.get().is_some_and(Option::is_some)
    }

    pub fn retained_bytes() -> [u64; 2] {
        [
            RETAINED_HOST.load(Ordering::Relaxed),
            RETAINED_HEAP.load(Ordering::Relaxed),
        ]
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
