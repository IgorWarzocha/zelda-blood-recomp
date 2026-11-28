//! A complete immutable binding belongs to its original descriptor-array owner.
//! Admission and targets stay with the current material. Published tables only
//! retain descriptor bytes and the device allocations consumed by commands.
use super::{GraphicsHeapArray, HeapDescriptor, RetainedDevice, resident::ResidentHeap};
use crate::Error;
use ash::vk;
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct GraphicsHeapBindingArray(Arc<BindingArray>);
struct BindingArray {
    owner: u64,
    kind: vk::DescriptorType,
    rows: Box<[HeapDescriptor]>,
    complete: Mutex<Option<GraphicsHeapArray>>,
}
impl RetainedDevice {
    /// The supplied descriptors are one complete, immutable, zero-origin array.
    /// The caller retains their actual targets until all consuming work retires.
    pub fn graphics_heap_binding_array(
        &self,
        rows: Vec<HeapDescriptor>,
    ) -> Result<GraphicsHeapBindingArray, Error> {
        self.binding_array(rows)
    }

    /// Retain the one ordinal belonging to this original view or sampler.
    pub fn graphics_heap_singleton(
        &self,
        descriptor: &HeapDescriptor,
    ) -> Result<GraphicsHeapBindingArray, Error> {
        self.binding_array(vec![descriptor.clone()])
    }

    fn binding_array(
        &self,
        rows: Vec<HeapDescriptor>,
    ) -> Result<GraphicsHeapBindingArray, Error> {
        let first = rows.first().ok_or(Error::Pipeline)?;
        if rows.len() > u32::MAX as usize
            || rows
                .iter()
                .any(|row| row.owner != self.owner.owner || row.kind != first.kind)
        {
            return Err(Error::Pipeline);
        }
        Ok(GraphicsHeapBindingArray(Arc::new(BindingArray {
            owner: self.owner.owner,
            kind: first.kind,
            rows: rows.into_boxed_slice(),
            complete: Mutex::new(None),
        })))
    }
}
impl GraphicsHeapBindingArray {
    pub fn count(&self) -> u32 {
        self.0.rows.len() as u32
    }
    pub fn metadata_bytes(&self) -> usize {
        std::mem::size_of::<BindingArray>()
            + 2 * std::mem::size_of::<usize>()
            + std::mem::size_of_val(self.0.rows.as_ref())
            + self
                .0
                .complete
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .as_ref()
                .map_or(0, GraphicsHeapArray::metadata_bytes)
    }
    pub(super) fn qualifies(
        &self,
        device: &RetainedDevice,
        kind: vk::DescriptorType,
        end: u32,
    ) -> bool {
        self.0.owner == device.owner.owner && self.0.kind == kind && self.count() == end
    }
    /// Enumerate only for original publication or explicit capability/capacity composition.
    pub fn fallback_rows(&self) -> impl ExactSizeIterator<Item = (u32, &HeapDescriptor)> {
        self.0
            .rows
            .iter()
            .enumerate()
            .map(|(i, row)| (i as u32, row))
    }
    pub(super) fn lend(
        &self,
        device: &RetainedDevice,
        heap: &Arc<ResidentHeap>,
    ) -> Result<Option<GraphicsHeapArray>, Error> {
        let mut complete = self.0.complete.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(array) = complete
            .as_ref()
            .filter(|array| Arc::ptr_eq(array.heap(), heap))
        {
            return Ok(Some(array.clone()));
        }
        let Some((array, _)) = GraphicsHeapArray::complete(device, heap, &self.0.rows)? else {
            return Ok(None);
        };
        *complete = Some(array.clone());
        Ok(Some(array))
    }
}
