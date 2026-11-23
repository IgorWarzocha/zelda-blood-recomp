//! One table generation publishes each ordinal once. Original scalar owners
//! nominate generations; current selections independently qualify every cell.
use super::{
    GraphicsHeapPlan, HeapDescriptor, RetainedDevice,
    resident::{ARRAY_BYTES, ResidentHeap},
    stats::Work,
};
use crate::{
    Error,
    gpu::{buffer::Buffer, game::buffer_pool::Kind},
};
use std::sync::{
    Arc, Mutex, Weak,
    atomic::{AtomicU64, Ordering},
};

mod cells;
mod owner;
mod reuse;
use cells::Cells;
pub use owner::GraphicsHeapArrayOwner;
pub(super) use reuse::CompleteTables;

pub(super) enum Publication {
    Ready,
    Conflict,
    Full,
}

#[derive(Clone)]
pub struct GraphicsHeapArray(Arc<Array>, Weak<GraphicsHeapArrayOwner>);
struct Array {
    heap: Arc<ResidentHeap>,
    buffer: Option<Buffer>,
    address: u64,
    count: u32,
    // Only published ordinals need CPU metadata. No full catalogue copy or scan.
    cells: Mutex<Cells>,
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
        if retained {
            super::stats::array_generation();
        }
        let metadata = (std::mem::size_of::<Array>() + 2 * std::mem::size_of::<usize>()) as u64;
        super::stats::array_metadata(metadata, true);
        Ok(Some(Self(
            Arc::new(Array {
                heap,
                buffer: Some(buffer),
                address,
                count,
                cells: Mutex::new(Cells::default()),
                retained,
                bytes,
                metadata: AtomicU64::new(metadata),
            }),
            Weak::new(),
        )))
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
    pub(super) fn visit_metadata(&self, visit: &mut dyn FnMut(usize, usize, usize) -> bool) {
        visit(Arc::as_ptr(&self.0) as usize, self.metadata_bytes(), 0);
    }
    /// Omitted ordinals must remain impossible for this invocation to consume.
    /// Their earlier published bytes grant neither target ownership nor admission.
    /// A changed selected descriptor is a conflict and needs another generation.
    pub(super) fn publish(
        &self,
        rows: &[(u32, &HeapDescriptor)],
        work: &mut Work,
    ) -> Result<Publication, Error> {
        let mut cells = self.0.cells.lock().unwrap_or_else(|p| p.into_inner());
        let mut missing = Vec::new();
        let mut lent = 0;
        for &(element, descriptor) in rows {
            if element >= self.0.count || descriptor.owner != self.0.heap.owner.owner {
                return Err(Error::Pipeline);
            }
            match cells.get(element) {
                Some(cell) if cell.matches(descriptor) => lent += 1,
                Some(_) => {
                    work.conflicts += 1;
                    return Ok(Publication::Conflict);
                }
                None => {
                    let Some(cell) = self.0.heap.cell(descriptor)? else {
                        return Ok(Publication::Full);
                    };
                    missing.push((element, cell));
                }
            }
        }
        self.commit(&mut cells, missing, work)?;
        work.lent += lent;
        Ok(Publication::Ready)
    }

    fn commit(
        &self,
        cells: &mut Cells,
        missing: Vec<(u32, Arc<super::resident::Cell>)>,
        work: &mut Work,
    ) -> Result<(), Error> {
        // Indexed admission supplies sorted unique rows. Batch only adjacent
        // unpublished words, never an old word or an untouched sparse hole.
        let buffer = self.0.buffer.as_ref().unwrap();
        let mut begin = 0;
        let mut words = Vec::new();
        while begin < missing.len() {
            let mut end = begin + 1;
            while end < missing.len() && missing[end].0 == missing[end - 1].0 + 1 {
                end += 1;
            }
            words.clear();
            words.extend(
                missing[begin..end]
                    .iter()
                    .flat_map(|(_, cell)| cell.offset.to_ne_bytes()),
            );
            buffer.upload(
                &self.0.heap.owner.logical.device,
                u64::from(missing[begin].0) * 4,
                &words,
            )?;
            work.write_batches += 1;
            begin = end;
        }
        work.published += missing.len() as u64;
        let added = cells.insert(missing);
        if added != 0 {
            self.0.metadata.fetch_add(added as u64, Ordering::Relaxed);
            super::stats::array_metadata(added as u64, true);
        }
        Ok(())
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
