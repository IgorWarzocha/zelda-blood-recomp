//! GPU ordinal indirection consumes original resident descriptor cells.
use super::{
    GraphicsHeapArray, GraphicsHeapBindingArray, GraphicsHeapPlan, HeapDescriptor,
    NATIVE_HEAP_BASE, OrdinalOperand, RetainedDevice, TAPE_ORDINAL_END, TAPE_SELECTED,
    resident::ResidentHeap, stats::Work,
};
use crate::Error;
use ash::vk;
use std::{collections::BTreeMap, sync::Arc};

pub(super) struct Indexed {
    heap: Arc<ResidentHeap>,
    _arrays: Vec<GraphicsHeapArray>,
    products: Vec<super::GraphicsHeapBindingProduct>,
    roots: Box<[u8]>,
    operands: Box<[OrdinalOperand]>,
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
        let Inputs {
            mut groups,
            original,
        } = Inputs::new(device, plan, extents, rows, complete)?;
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
            products: Vec::new(),
            roots: vec![0; plan.0.bindings.len() * 8].into_boxed_slice(),
            operands: vec![OrdinalOperand::default(); plan.0.bindings.len()].into_boxed_slice(),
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
                snapshot.operands[at / 8] = OrdinalOperand {
                    address: array.address(),
                    values: array.complete_words(),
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
            let mut projected =
                (heap.shared && owned && rows.len() <= TAPE_SELECTED && *end <= TAPE_ORDINAL_END)
                    .then(|| Vec::with_capacity(rows.len()));
            let prepared = shared
                .map(|array| array.prepare(device, rows, work, &mut projected))
                .transpose()?
                .flatten();
            let array = if let Some(array) = prepared {
                work.shared += 1;
                array
            } else {
                projected = None;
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
            snapshot.operands[at / 8] = OrdinalOperand {
                address: array.address(),
                values: projected.map(Arc::from),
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
        let input = Inputs::new(device, plan, extents, rows, complete)?;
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
                    operand: built.operands[at / 8].clone(),
                }
            })
            .collect();
        Ok(Some(super::GraphicsHeapBindingProduct(Arc::new(
            super::product::Product {
                heap: built.heap,
                arrays: built._arrays,
                bindings,
                private_bytes: built.private_bytes,
                retention: Default::default(),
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
        let mut operands =
            vec![OrdinalOperand::default(); plan.0.bindings.len()].into_boxed_slice();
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
                let address = if row.operand.address == 0 {
                    heap.empty_indices
                } else {
                    row.operand.address
                };
                roots[at..at + 8].copy_from_slice(&address.to_ne_bytes());
                operands[at / 8] = row.operand.clone();
            }
        }
        if used.iter().any(|used| !used) {
            return Ok(None);
        }
        super::stats::snapshot(Some(&Work::default()));
        Ok(Some(Self {
            heap: heap.clone(),
            _arrays: Vec::new(),
            products: products.to_vec(),
            roots,
            operands,
            private_bytes: 0,
        }))
    }

    pub(super) fn allocation_bytes(&self) -> u64 {
        self.private_bytes
    }
    pub(super) fn optionally_retainable(&self) -> bool {
        self.products
            .iter()
            .all(super::GraphicsHeapBindingProduct::retained)
    }
    pub(super) fn has_shared_products(&self) -> bool {
        !self.products.is_empty()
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

    pub(super) fn table_operands(&self) -> &[OrdinalOperand] {
        &self.operands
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

/// One original publication validates its exact row groups before lending tables.
struct Inputs<'a> {
    groups: BTreeMap<u32, (u32, Vec<(u32, &'a HeapDescriptor)>)>,
    original: BTreeMap<u32, &'a GraphicsHeapBindingArray>,
}
impl<'a> Inputs<'a> {
    fn new(
        device: &RetainedDevice,
        plan: &GraphicsHeapPlan,
        extents: &[(u32, u32)],
        rows: &[(u32, u32, &'a HeapDescriptor)],
        complete: &[(u32, &'a GraphicsHeapBindingArray)],
    ) -> Result<Self, Error> {
        let mut groups = BTreeMap::<u32, (u32, Vec<(u32, &HeapDescriptor)>)>::new();
        for &(binding, end) in extents {
            if end == 0
                || !plan.0.bindings.contains_key(&binding)
                || groups.insert(binding, (end, Vec::new())).is_some()
            {
                return Err(Error::Pipeline);
            }
        }
        for &(binding, element, descriptor) in rows {
            let (end, group) = groups.get_mut(&binding).ok_or(Error::Missing)?;
            if element >= *end
                || descriptor.owner != device.owner.owner
                || descriptor.kind != plan.0.bindings[&binding].kind
            {
                return Err(Error::Pipeline);
            }
            group.push((element, descriptor));
        }
        let mut original = BTreeMap::new();
        for &(binding, array) in complete {
            let (end, selected) = groups.get(&binding).ok_or(Error::Missing)?;
            if !selected.is_empty()
                || !array.qualifies(device, plan.0.bindings[&binding].kind, *end)
                || original.insert(binding, array).is_some()
            {
                return Err(Error::Pipeline);
            }
        }
        for (_, rows) in groups.values_mut() {
            rows.sort_unstable_by_key(|row| row.0);
            if rows.windows(2).any(|pair| pair[0].0 == pair[1].0) {
                return Err(Error::Pipeline);
            }
        }
        Ok(Self { groups, original })
    }
}
