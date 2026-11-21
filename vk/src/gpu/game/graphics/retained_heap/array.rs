//! A catalogue owns one ordinal table. Each cell is published once and never
//! overwritten, including while a different selection is using the same table.
use super::{
    GraphicsHeapPlan, HeapDescriptor, RetainedDevice,
    resident::{ARRAY_BYTES, Cell, ResidentHeap},
    stats::Work,
};
use crate::{
    Error,
    gpu::{buffer::Buffer, game::buffer_pool::Kind},
};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicU64, Ordering},
};

pub struct GraphicsHeapArrayOwner {
    count: u32,
    array: OnceLock<GraphicsHeapArray>,
}
impl GraphicsHeapArrayOwner {
    pub fn new(count: u32) -> Self {
        Self {
            count,
            array: OnceLock::new(),
        }
    }
    pub fn lend(
        &self,
        device: &RetainedDevice,
        plan: &GraphicsHeapPlan,
    ) -> Result<Option<GraphicsHeapArray>, Error> {
        let Some(heap) = &plan.0.resident else {
            return Ok(None);
        };
        if let Some(array) = self.array.get() {
            if !Arc::ptr_eq(heap, &array.0.heap) {
                return Err(Error::Device);
            }
            return Ok(Some(array.clone()));
        }
        let Some(array) = GraphicsHeapArray::new(device, heap.clone(), self.count, true)? else {
            return Ok(None);
        };
        Ok(Some(self.array.get_or_init(|| array).clone()))
    }
    pub fn count(&self) -> u32 {
        self.count
    }
    pub fn metadata_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self
                .array
                .get()
                .map_or(0, GraphicsHeapArray::metadata_bytes)
    }
    pub fn allocation_bytes(&self) -> u64 {
        self.array
            .get()
            .map_or(0, GraphicsHeapArray::allocation_bytes)
    }
}
#[derive(Clone)]
pub struct GraphicsHeapArray(Arc<Array>);
struct Array {
    heap: Arc<ResidentHeap>,
    buffer: Option<Buffer>,
    address: u64,
    count: u32,
    // Only published ordinals need CPU metadata. No full catalogue copy or scan.
    cells: Mutex<Vec<(u32, Arc<Cell>)>>,
    retained: bool,
    bytes: u64,
    metadata: AtomicU64,
}
impl GraphicsHeapArray {
    pub(super) fn new(
        device: &RetainedDevice,
        heap: Arc<ResidentHeap>,
        count: u32,
        retained: bool,
    ) -> Result<Option<Self>, Error> {
        if count == 0 {
            return Err(Error::Pipeline);
        }
        let size = u64::from(count).checked_mul(4).ok_or(Error::Memory)?;
        let estimate = size.max(256).next_power_of_two();
        if retained && heap.arrays.load(Ordering::Relaxed).saturating_add(estimate) > ARRAY_BYTES {
            return Ok(None);
        }
        let buffer = device.owner.descriptor_heap_buffer(&device.heaps, size)?;
        let bytes = buffer.allocation_size;
        if retained
            && heap
                .arrays
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                    n.checked_add(bytes).filter(|v| *v <= ARRAY_BYTES)
                })
                .is_err()
        {
            device.owner.recycle_buffer(Kind::DescriptorHeap, buffer);
            super::stats::array_refused();
            return Ok(None);
        }
        let address = buffer.device_address(device.device());
        if address == 0 || address % 4 != 0 {
            if retained {
                heap.arrays.fetch_sub(bytes, Ordering::Relaxed);
            }
            device.owner.recycle_buffer(Kind::DescriptorHeap, buffer);
            return Err(Error::Memory);
        }
        super::stats::arrays(bytes, true);
        let metadata = (std::mem::size_of::<Array>() + 2 * std::mem::size_of::<usize>()) as u64;
        super::stats::array_metadata(metadata, true);
        Ok(Some(Self(Arc::new(Array {
            heap,
            buffer: Some(buffer),
            address,
            count,
            cells: Mutex::new(Vec::new()),
            retained,
            bytes,
            metadata: AtomicU64::new(metadata),
        }))))
    }
    pub(super) fn address(&self) -> u64 {
        self.0.address
    }
    pub(super) fn heap(&self) -> &Arc<ResidentHeap> {
        &self.0.heap
    }
    pub(super) fn count(&self) -> u32 {
        self.0.count
    }
    pub fn allocation_bytes(&self) -> u64 {
        self.0.bytes
    }
    pub fn metadata_bytes(&self) -> usize {
        self.0.metadata.load(Ordering::Relaxed) as usize
    }
    /// Omitted ordinals must remain impossible for this invocation to consume.
    /// Their earlier published bytes grant neither target ownership nor admission.
    /// A changed selected descriptor is a conflict and needs a private table.
    pub(super) fn publish(
        &self,
        rows: &[(u32, &HeapDescriptor)],
        work: &mut Work,
    ) -> Result<bool, Error> {
        let mut cells = self.0.cells.lock().unwrap_or_else(|p| p.into_inner());
        let mut missing = Vec::new();
        let mut lent = 0;
        for &(element, descriptor) in rows {
            if element >= self.0.count || descriptor.owner != self.0.heap.owner.owner {
                return Err(Error::Pipeline);
            }
            match cells.binary_search_by_key(&element, |v| v.0) {
                Ok(at) if cells[at].1.matches(descriptor) => lent += 1,
                Ok(_) => {
                    work.conflicts += 1;
                    return Ok(false);
                }
                Err(_) => {
                    let Some(cell) = self.0.heap.cell(descriptor)? else {
                        return Ok(false);
                    };
                    missing.push((element, cell));
                }
            }
        }
        let buffer = self.0.buffer.as_ref().unwrap();
        for (element, cell) in missing {
            let at = cells.binary_search_by_key(&element, |v| v.0).unwrap_err();
            buffer.upload(
                &self.0.heap.owner.logical.device,
                u64::from(element) * 4,
                &cell.offset.to_ne_bytes(),
            )?;
            let before = cells.capacity();
            cells.insert(at, (element, cell));
            let added = (cells.capacity() - before) * std::mem::size_of::<(u32, Arc<Cell>)>();
            if added != 0 {
                self.0.metadata.fetch_add(added as u64, Ordering::Relaxed);
                super::stats::array_metadata(added as u64, true);
            }
            work.published += 1;
        }
        work.lent += lent;
        Ok(true)
    }
}
impl Drop for Array {
    fn drop(&mut self) {
        // Array/command leases, not cache eviction, decide when these slots die.
        if self.retained {
            self.heap.arrays.fetch_sub(self.bytes, Ordering::Relaxed);
        }
        super::stats::arrays(self.bytes, false);
        super::stats::array_metadata(self.metadata.load(Ordering::Relaxed), false);
        if let Some(buffer) = self.buffer.take() {
            self.heap.owner.recycle_buffer(Kind::DescriptorHeap, buffer);
        }
    }
}
