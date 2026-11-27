//! Populate only supplied rows of private, coherently mapped heap storage.
use super::{Binding, GraphicsHeapPlan, NATIVE_HEAP_BASE, RECORD_BYTES, RetainedDevice};
use crate::{
    Error,
    gpu::{
        descriptor_heap::AddressRange,
        game::{buffer_pool::Kind, native::NATIVE_HEAP_END},
    },
};
use ash::vk;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, atomic::Ordering},
};

/// The immutable user ranges and their implementation-reserved ranges.
/// Descriptor targets are owned by the launch; this object owns the heap bytes.
pub struct GraphicsHeapSnapshot {
    plan: GraphicsHeapPlan,
    buffer: Option<crate::gpu::buffer::Buffer>,
    resource: Option<AddressRange>,
    sampler: Option<AddressRange>,
    root: u64,
    indexed: Option<super::indexed::Indexed>,
}

/// A cache key for one physical resident heap, without owning its device or
/// resources. The weak allocation witness prevents recycled-address matches.
pub struct GraphicsHeapIdentity(std::sync::Weak<super::resident::ResidentHeap>);

impl GraphicsHeapIdentity {
    pub fn live(&self) -> bool {
        self.0.strong_count() != 0
    }

    pub fn matches(&self, snapshot: &GraphicsHeapSnapshot) -> bool {
        snapshot
            .indexed
            .as_ref()
            .is_some_and(|indexed| indexed.matches_heap(&self.0))
    }
}

struct Placement<'a> {
    binding: &'a Binding,
    offset: u32,
    end: u32,
}

fn align(value: u64, alignment: u64) -> Result<u64, Error> {
    Ok(value.checked_add(alignment - 1).ok_or(Error::Memory)? & !(alignment - 1))
}

fn advance(cursor: &mut u64, size: u64) -> Result<u64, Error> {
    let at = *cursor;
    *cursor = at.checked_add(size).ok_or(Error::Memory)?;
    Ok(at)
}

impl RetainedDevice {
    /// `extents` describes each addressable binding's exclusive element end.
    /// Only `rows` are populated; holes and omitted bindings are not null
    /// descriptors. The caller must prove that no execution can read them.
    pub fn graphics_heap_snapshot(
        &self,
        plan: &GraphicsHeapPlan,
        extents: &[(u32, u32)],
        rows: &[(u32, u32, &super::HeapDescriptor)],
        arrays: &[(u32, super::GraphicsHeapArray)],
        complete: &[(u32, &super::GraphicsHeapBindingArray)],
    ) -> Result<GraphicsHeapSnapshot, Error> {
        if !Arc::ptr_eq(&self.owner, &plan.0.owner) || self.owner.faulted.load(Ordering::Acquire) {
            return Err(Error::Device);
        }
        if plan.0.resident.is_some() {
            let indexed =
                super::indexed::Indexed::new(self, plan, extents, rows, arrays, complete)?;
            return Ok(GraphicsHeapSnapshot {
                plan: plan.clone(),
                buffer: None,
                resource: None,
                sampler: None,
                root: 0,
                indexed: Some(indexed),
            });
        }
        if !complete.is_empty() {
            return Err(Error::Pipeline);
        }
        super::stats::snapshot(None);
        let props = &self.graphics_heap()?.properties;
        let mut snapshot = GraphicsHeapSnapshot {
            plan: plan.clone(),
            buffer: None,
            resource: None,
            sampler: None,
            root: 0,
            indexed: None,
        };
        if plan.0.bindings.is_empty() && extents.is_empty() && rows.is_empty() {
            return Ok(snapshot);
        }

        let mut resource_size = props.resource_reserved;
        let mut sampler_size = props.sampler_reserved;
        let mut placements = HashMap::with_capacity(extents.len());
        for &(slot, end) in extents {
            let binding = plan.0.bindings.get(&slot).ok_or(Error::Missing)?;
            if end == 0 || placements.contains_key(&slot) {
                return Err(Error::Pipeline);
            }
            let size = if binding.kind == vk::DescriptorType::SAMPLER {
                &mut sampler_size
            } else {
                &mut resource_size
            };
            *size = align(*size, binding.alignment)?;
            let array_size = u64::from(end)
                .checked_mul(binding.size)
                .ok_or(Error::Memory)?;
            let offset = advance(size, array_size)?
                .try_into()
                .map_err(|_| Error::Memory)?;
            placements.insert(
                slot,
                Placement {
                    binding,
                    offset,
                    end,
                },
            );
        }
        if resource_size > props.max_resource_size || sampler_size > props.max_sampler_size {
            return Err(Error::Memory);
        }
        // Bind the heaps used statically by the pipeline, even when launch
        // qualification leaves one of them without a dynamically accessed row.
        let resource = plan
            .0
            .resources
            .then_some((resource_size.max(1), props.resource_alignment));
        let sampler = plan
            .0
            .samplers
            .then_some((sampler_size.max(1), props.sampler_alignment));
        let table_size = (plan.0.bindings.len() as u64)
            .checked_mul(u64::from(RECORD_BYTES))
            .ok_or(Error::Memory)?;
        let mut allocation_size = table_size;
        for (size, alignment) in resource.into_iter().chain(sampler) {
            advance(&mut allocation_size, alignment - 1)?;
            advance(&mut allocation_size, size)?;
        }
        let device = self.device();
        snapshot.buffer = Some(
            self.owner
                .descriptor_heap_buffer(self.physical, allocation_size)?,
        );
        let buffer = snapshot.buffer.as_ref().ok_or(Error::Memory)?;
        let address = buffer.device_address(device);
        if address == 0 || address % 4 != 0 {
            return Err(Error::Memory);
        }
        snapshot.root = address;
        let mut cursor = address.checked_add(table_size).ok_or(Error::Memory)?;
        let mut range = |(size, alignment)| -> Result<AddressRange, Error> {
            cursor = align(cursor, alignment)?;
            Ok(AddressRange {
                address: advance(&mut cursor, size)?,
                size,
            })
        };
        snapshot.resource = resource.map(&mut range).transpose()?;
        snapshot.sampler = sampler.map(range).transpose()?;
        for placement in placements.values() {
            let offset = placement.offset.to_ne_bytes();
            let record = u64::from(placement.binding.record);
            buffer.upload(record, &offset)?;
            if placement.binding.kind == vk::DescriptorType::SAMPLER {
                buffer.upload(record + 4, &offset)?;
            }
        }
        let mut used = HashSet::with_capacity(rows.len());
        for &(slot, element, descriptor) in rows {
            let p = placements.get(&slot).ok_or(Error::Missing)?;
            if descriptor.owner != self.owner.owner {
                return Err(Error::Device);
            }
            if descriptor.kind != p.binding.kind
                || element >= p.end
                || !used.insert((slot, element))
            {
                return Err(Error::Pipeline);
            }
            let heap = if p.binding.kind == vk::DescriptorType::SAMPLER {
                snapshot.sampler
            } else {
                snapshot.resource
            }
            .ok_or(Error::Phase)?;
            let offset =
                heap.address - address + u64::from(p.offset) + u64::from(element) * p.binding.size;
            buffer.upload(offset, descriptor.bytes.as_slice())?;
        }
        Ok(snapshot)
    }
}

impl GraphicsHeapSnapshot {
    pub(super) fn from_indexed(plan: GraphicsHeapPlan, indexed: super::indexed::Indexed) -> Self {
        Self {
            plan,
            buffer: None,
            resource: None,
            sampler: None,
            root: 0,
            indexed: Some(indexed),
        }
    }

    /// Private invocation storage, including Vulkan requirement padding.
    /// Shared resident heaps and original catalogue tables have their own
    /// bounded owner budgets and are counted once by resident heap statistics.
    pub fn allocation_bytes(&self) -> u64 {
        self.indexed.as_ref().map_or_else(
            || {
                self.buffer
                    .as_ref()
                    .map_or(0, |buffer| buffer.allocation_size)
            },
            |indexed| indexed.allocation_bytes(),
        )
    }

    pub fn optionally_retainable(&self) -> bool {
        self.indexed
            .as_ref()
            .is_none_or(super::indexed::Indexed::optionally_retainable)
    }

    pub fn has_shared_products(&self) -> bool {
        self.indexed
            .as_ref()
            .is_some_and(super::indexed::Indexed::has_shared_products)
    }

    /// A stable physical heap only. It carries no current descriptor admission.
    pub fn resident_heap_identity(&self) -> Option<usize> {
        self.indexed.as_ref().map(|indexed| indexed.identity())
    }

    /// Nominate this original heap without retaining a device/resource cycle.
    pub fn resident_identity(&self) -> Option<GraphicsHeapIdentity> {
        self.indexed
            .as_ref()
            .map(|indexed| GraphicsHeapIdentity(indexed.weak_heap()))
    }

    /// The compiled shader schema consumes no descriptors, so no resource or
    /// sampler heap binding is required. Stage BDA roots still remain live.
    pub fn descriptor_free(&self) -> bool {
        self.plan.0.bindings.is_empty()
    }

    /// Immutable ordinal-table addresses consumed after the stage BDA roots.
    /// The snapshot owns the original tables through all generated executions.
    pub fn resident_table_roots(&self) -> Option<&[u8]> {
        self.indexed.as_ref().map(|indexed| indexed.table_roots())
    }

    pub fn resident_table_operands(&self) -> Option<&[super::OrdinalOperand]> {
        self.indexed
            .as_ref()
            .map(|indexed| indexed.table_operands())
    }

    /// Bind a resident heap once for a generated region. Per-draw roots are
    /// supplied by the region's PUSH_DATA tokens from the original snapshots.
    ///
    /// # Safety
    /// The recording, device, selected-row and lifetime requirements of `bind`
    /// apply. `same_heap` requires this exact physical heap still to be bound.
    pub unsafe fn bind_resident_heap(&self, command: vk::CommandBuffer, same_heap: bool) -> bool {
        let Some(indexed) = &self.indexed else {
            return false;
        };
        unsafe { indexed.bind_heap(command, same_heap) };
        true
    }

    /// # Safety
    /// `command` must be recording on this device for a compatible pipeline.
    /// Execution must only access supplied rows, with live descriptor target
    /// owners and the encoded image layouts. Keep this snapshot alive until
    /// every consuming command buffer is reset/freed, after physical completion.
    /// Exact same-type reserved ranges may be bound by multiple command buffers.
    pub unsafe fn bind(
        &self,
        command: vk::CommandBuffer,
        bda_roots: &[u8; NATIVE_HEAP_BASE as usize],
        same_resident_heap: bool,
    ) {
        if let Some(indexed) = &self.indexed {
            unsafe { indexed.bind(command, bda_roots, same_resident_heap) };
            return;
        }
        debug_assert!(!same_resident_heap);
        super::stats::bind(false);
        let heap = &self
            .plan
            .0
            .owner
            .logical
            .native_graphics
            .as_ref()
            .expect("enabled heap for the plan lifetime")
            .heap;
        if self.buffer.is_none() {
            unsafe { heap.push_data(command, 0, bda_roots) };
            return;
        }
        let mut push = [0; NATIVE_HEAP_END as usize];
        let (bda, roots) = push.split_at_mut(NATIVE_HEAP_BASE as usize);
        bda.copy_from_slice(bda_roots);
        for root in roots.chunks_exact_mut(8) {
            root.copy_from_slice(&self.root.to_ne_bytes());
        }
        unsafe {
            heap.bind_ranges(command, self.resource, self.sampler);
            heap.push_data(command, 0, &push);
        }
    }
}

impl Drop for GraphicsHeapSnapshot {
    fn drop(&mut self) {
        if let Some(buffer) = self.buffer.take() {
            self.plan
                .0
                .owner
                .recycle_buffer(Kind::DescriptorHeap, buffer);
        }
    }
}
