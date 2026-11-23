//! GPU ordinal indirection consumes original resident descriptor cells.
use super::{
    GraphicsHeapArray, GraphicsHeapBindingArray, GraphicsHeapPlan, HeapDescriptor,
    NATIVE_HEAP_BASE, OrdinalClass, RetainedDevice, resident::ResidentHeap, stats::Work,
};
use crate::Error;
use ash::vk;
use std::{collections::BTreeMap, sync::Arc};

mod inputs;

pub(super) struct Indexed {
    heap: Arc<ResidentHeap>,
    _arrays: Vec<GraphicsHeapArray>,
    _products: Vec<super::GraphicsHeapBindingProduct>,
    roots: Box<[u8]>,
    classes: Box<[OrdinalClass]>,
    private_bytes: u64,
}
impl Indexed {
    pub(super) fn new(
        device: &RetainedDevice,
        plan: &GraphicsHeapPlan,
        extents: &[(u32, u32)],
        rows: &[(u32, u32, &HeapDescriptor)],
        owners: &[(u32, GraphicsHeapArray)],
        complete: &[(u32, &GraphicsHeapBindingArray)],
    ) -> Result<Self, Error> {
        let inputs::Inputs {
            mut groups,
            original,
        } = inputs::Inputs::new(device, plan, extents, rows, complete)?;
        let heap = plan.0.resident.as_ref().ok_or(Error::Phase)?.clone();
        let mut work = Work::default();
        if let Some(snapshot) =
            Self::build(device, plan, heap, &groups, owners, &original, &mut work)?
        {
            super::stats::snapshot(Some(&work));
            return Ok(snapshot);
        }
        // Capacity is host policy. Required work still uses a compact private
        // indexed heap, with the same shader mappings and exact selected rows.
        work.fallback = true;
        let mut fallback_rows = rows.to_vec();
        for (&binding, array) in &original {
            let selected = &mut groups.get_mut(&binding).unwrap().1;
            selected.extend(array.fallback_rows());
            fallback_rows.extend(
                array
                    .fallback_rows()
                    .map(|(element, row)| (binding, element, row)),
            );
        }
        let private = ResidentHeap::private(device, &fallback_rows)?;
        let snapshot = Self::build(
            device,
            plan,
            private,
            &groups,
            &[],
            &BTreeMap::new(),
            &mut work,
        )?
        .ok_or(Error::Memory)?;
        super::stats::snapshot(Some(&work));
        Ok(snapshot)
    }
    fn build(
        device: &RetainedDevice,
        plan: &GraphicsHeapPlan,
        heap: Arc<ResidentHeap>,
        groups: &BTreeMap<u32, (u32, Vec<(u32, &HeapDescriptor)>)>,
        owners: &[(u32, GraphicsHeapArray)],
        complete: &BTreeMap<u32, &GraphicsHeapBindingArray>,
        work: &mut Work,
    ) -> Result<Option<Self>, Error> {
        let mut snapshot = Self {
            private_bytes: if heap.shared {
                0
            } else {
                heap.allocation_bytes()
            },
            heap: heap.clone(),
            _arrays: Vec::with_capacity(groups.len()),
            _products: Vec::new(),
            roots: vec![0; plan.0.bindings.len() * 8].into_boxed_slice(),
            classes: vec![OrdinalClass::Empty; plan.0.bindings.len()].into_boxed_slice(),
        };
        for root in snapshot.roots.chunks_exact_mut(8) {
            root.copy_from_slice(&heap.empty_indices.to_ne_bytes());
        }
        for (&binding, (end, rows)) in groups {
            if let Some(original) = complete.get(&binding) {
                let Some(array) = original.lend(device, &heap, work)? else {
                    return Ok(None);
                };
                work.shared += 1;
                let at = (plan.0.bindings[&binding].push - NATIVE_HEAP_BASE) as usize;
                snapshot.roots[at..at + 8].copy_from_slice(&array.address().to_ne_bytes());
                snapshot.classes[at / 8] = if heap.shared {
                    OrdinalClass::complete(array.count())
                } else {
                    OrdinalClass::Private
                };
                snapshot._arrays.push(array);
                continue;
            }
            // Current ordered qualification proved an empty sparse binding
            // unconsumed. Do not materialize its virtual catalogue or a table.
            if rows.is_empty() {
                continue;
            }
            work.generic_arrays += 1;
            work.generic_rows += rows.len() as u64;
            let shared = owners
                .iter()
                .find(|(b, a)| *b == binding && a.count() >= *end && Arc::ptr_eq(a.heap(), &heap))
                .map(|(_, a)| a.clone());
            let owned = shared.is_some();
            let prepared = shared
                .map(|array| array.prepare(device, rows, work))
                .transpose()?
                .flatten();
            let array = if let Some(array) = prepared {
                work.shared += 1;
                array
            } else {
                let array = GraphicsHeapArray::new(device, heap.clone(), *end, false)?
                    .ok_or(Error::Memory)?;
                if !matches!(array.publish(rows, work)?, super::array::Publication::Ready) {
                    return Ok(None);
                }
                snapshot.private_bytes += array.allocation_bytes();
                work.private += 1;
                array
            };
            let at = (plan.0.bindings[&binding].push - NATIVE_HEAP_BASE) as usize;
            snapshot.roots[at..at + 8].copy_from_slice(&array.address().to_ne_bytes());
            snapshot.classes[at / 8] = if heap.shared {
                OrdinalClass::selected(rows.len(), *end, owned)
            } else {
                OrdinalClass::Private
            };
            snapshot._arrays.push(array);
        }
        Ok(Some(snapshot))
    }
    pub(super) fn product(
        device: &RetainedDevice,
        plan: &GraphicsHeapPlan,
        extents: &[(u32, u32)],
        rows: &[(u32, u32, &HeapDescriptor)],
        owners: &[(u32, GraphicsHeapArray)],
        complete: &[(u32, &GraphicsHeapBindingArray)],
    ) -> Result<Option<super::GraphicsHeapBindingProduct>, Error> {
        let Some(heap) = plan.0.resident.clone() else {
            return Ok(None);
        };
        let input = inputs::Inputs::new(device, plan, extents, rows, complete)?;
        let mut work = Work::default();
        let built = Self::build(
            device,
            plan,
            heap,
            &input.groups,
            owners,
            &input.original,
            &mut work,
        )?;
        super::stats::product(&work);
        let Some(built) = built else { return Ok(None) };
        let bindings = input
            .groups
            .keys()
            .map(|&binding| {
                let schema = &plan.0.bindings[&binding];
                let at = (schema.push - NATIVE_HEAP_BASE) as usize;
                super::product::Address {
                    binding,
                    kind: schema.kind,
                    address: u64::from_ne_bytes(built.roots[at..at + 8].try_into().unwrap()),
                    class: built.classes[at / 8],
                }
            })
            .collect();
        Ok(Some(super::GraphicsHeapBindingProduct(Arc::new(
            super::product::Product {
                heap: built.heap,
                arrays: built._arrays,
                bindings,
                private_bytes: built.private_bytes,
            },
        ))))
    }

    pub(super) fn compose(
        plan: &GraphicsHeapPlan,
        products: &[super::GraphicsHeapBindingProduct],
    ) -> Result<Option<Self>, Error> {
        let Some(heap) = plan.0.resident.as_ref() else {
            return Ok(None);
        };
        let mut used = vec![false; plan.0.bindings.len()];
        let mut roots = vec![0; plan.0.bindings.len() * 8].into_boxed_slice();
        let mut classes = vec![OrdinalClass::Empty; plan.0.bindings.len()].into_boxed_slice();
        for product in products {
            if !Arc::ptr_eq(heap, &product.0.heap) {
                return Ok(None);
            }
            for row in &product.0.bindings {
                let Some(binding) = plan.0.bindings.get(&row.binding) else {
                    return Ok(None);
                };
                if binding.kind != row.kind {
                    return Ok(None);
                }
                let at = (binding.push - NATIVE_HEAP_BASE) as usize;
                if std::mem::replace(&mut used[at / 8], true) {
                    return Ok(None);
                }
                roots[at..at + 8].copy_from_slice(&row.address.to_ne_bytes());
                classes[at / 8] = row.class;
            }
        }
        if used.iter().any(|used| !used) {
            return Ok(None);
        }
        super::stats::snapshot(Some(&Work::default()));
        Ok(Some(Self {
            heap: heap.clone(),
            _arrays: Vec::new(),
            _products: products.to_vec(),
            roots,
            classes,
            private_bytes: 0,
        }))
    }

    pub(super) fn allocation_bytes(&self) -> u64 {
        self.private_bytes
    }
    pub(super) fn identity(&self) -> usize {
        Arc::as_ptr(&self.heap) as usize
    }
    pub(super) fn weak_heap(&self) -> std::sync::Weak<ResidentHeap> {
        Arc::downgrade(&self.heap)
    }

    pub(super) fn matches_heap(&self, original: &std::sync::Weak<ResidentHeap>) -> bool {
        original.as_ptr() == Arc::as_ptr(&self.heap)
    }

    pub(super) fn table_roots(&self) -> &[u8] {
        &self.roots
    }

    pub(super) fn table_classes(&self) -> &[OrdinalClass] {
        &self.classes
    }

    pub(super) unsafe fn bind_heap(&self, command: vk::CommandBuffer, same_heap: bool) {
        let heap = &self
            .heap
            .owner
            .logical
            .native_graphics
            .as_ref()
            .expect("retained heap device")
            .heap;
        super::stats::bind(same_heap);
        if !same_heap {
            unsafe {
                heap.bind_ranges(
                    command,
                    Some(self.heap.ranges[0]),
                    Some(self.heap.ranges[1]),
                );
            }
        }
    }

    pub(super) unsafe fn bind(
        &self,
        command: vk::CommandBuffer,
        bda_roots: &[u8; NATIVE_HEAP_BASE as usize],
        same_heap: bool,
    ) {
        let heap = &self
            .heap
            .owner
            .logical
            .native_graphics
            .as_ref()
            .expect("retained heap device")
            .heap;
        unsafe {
            self.bind_heap(command, same_heap);
            heap.push_data(command, 0, bda_roots);
            heap.push_data(command, NATIVE_HEAP_BASE, &self.roots);
        }
    }
}
