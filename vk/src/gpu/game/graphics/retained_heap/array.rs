//! One table generation publishes each ordinal once. Original scalar owners
//! nominate generations; current selections independently qualify every cell.
use super::{
    GraphicsHeapPlan, HeapDescriptor, RetainedDevice,
    resident::{ARRAY_BYTES, Cell, ResidentHeap},
    stats::Work,
};
use crate::{
    Error,
    gpu::{buffer::Buffer, game::buffer_pool::Kind},
};
use std::mem::size_of;
use std::sync::{
    Arc, Mutex, OnceLock, Weak,
    atomic::{AtomicU64, Ordering},
};

mod owner;
mod reuse;
pub use owner::GraphicsHeapArrayOwner;
pub(super) use reuse::CompleteTables;

pub(super) enum Publication {
    Ready,
    Conflict,
    Full,
}

enum Storage {
    Slab { offset: u64, class: usize },
    Owned(Option<Buffer>),
}

#[derive(Clone)]
pub struct GraphicsHeapArray(Arc<Array>, Weak<GraphicsHeapArrayOwner>);
struct Array {
    heap: Arc<ResidentHeap>,
    storage: Storage,
    address: u64,
    count: u32,
    // Only published ordinals need CPU metadata. No full catalogue copy or scan.
    cells: Mutex<Cells>,
    complete_words: OnceLock<Arc<[(u32, u32)]>>,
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
        let (storage, address, bytes) = if retained
            && let Some((offset, bytes, class, address)) = heap.alloc_array(size)
        {
            heap.arrays.fetch_add(bytes, Ordering::Relaxed);
            (Storage::Slab { offset, class }, address, bytes)
        } else {
            let estimate = size.max(256).next_power_of_two();
            if retained && heap.arrays.load(Ordering::Relaxed).saturating_add(estimate) > ARRAY_BYTES {
                return Ok(None);
            }
            let buffer = device.owner.descriptor_heap_buffer(device.physical, size)?;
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
            (Storage::Owned(Some(buffer)), address, bytes)
        };
        super::stats::arrays(bytes, true);
        if retained {
            super::stats::array_generation();
        }
        let metadata = (std::mem::size_of::<Array>() + 2 * std::mem::size_of::<usize>()) as u64;
        super::stats::array_metadata(metadata, true);
        Ok(Some(Self(
            Arc::new(Array {
                heap,
                storage,
                address,
                count,
                cells: Mutex::new(Cells::default()),
                complete_words: OnceLock::new(),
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
    /// Omitted ordinals must remain impossible for this invocation to consume.
    /// Their earlier published bytes grant neither target ownership nor admission.
    /// A changed selected descriptor is a conflict and needs another generation.
    pub(super) fn publish(
        &self,
        rows: &[(u32, &HeapDescriptor)],
        work: &mut Work,
    ) -> Result<Publication, Error> {
        self.publish_selected(rows, work, &mut None)
    }

    pub(super) fn publish_selected(
        &self,
        rows: &[(u32, &HeapDescriptor)],
        work: &mut Work,
        projected: &mut Option<Vec<(u32, u32)>>,
    ) -> Result<Publication, Error> {
        if let Some(words) = projected.as_mut() {
            words.clear();
        }
        let mut cells = self.0.cells.lock().unwrap_or_else(|p| p.into_inner());
        let mut missing = Vec::new();
        let mut lent = 0;
        for &(element, descriptor) in rows {
            if element >= self.0.count || descriptor.owner != self.0.heap.owner.owner {
                return Err(Error::Pipeline);
            }
            let offset = match cells.get(element) {
                Some(cell) if cell.matches(descriptor) => {
                    lent += 1;
                    cell.offset
                }
                Some(_) => {
                    work.conflicts += 1;
                    return Ok(Publication::Conflict);
                }
                None => {
                    let Some(cell) = self.0.heap.cell(descriptor)? else {
                        return Ok(Publication::Full);
                    };
                    let offset = cell.offset;
                    missing.push((element, cell));
                    offset
                }
            };
            if let Some(words) = projected.as_mut() {
                words.push((element, offset));
            }
        }
        self.commit(&mut cells, missing, work)?;
        work.lent += lent;
        Ok(Publication::Ready)
    }

    pub(super) fn complete_words(&self) -> Option<Arc<[(u32, u32)]>> {
        if !self.0.heap.shared || self.count() as usize > super::TAPE_COMPLETE {
            return None;
        }
        Some(
            self.0
                .complete_words
                .get_or_init(|| {
                    let cells = self.0.cells.lock().unwrap_or_else(|p| p.into_inner());
                    let words: Arc<[(u32, u32)]> = (0..self.count())
                        .map(|i| (i, cells.get(i).expect("complete ordinal table").offset))
                        .collect();
                    let bytes = std::mem::size_of_val(&*words) as u64;
                    self.0.metadata.fetch_add(bytes, Ordering::Relaxed);
                    super::stats::array_metadata(bytes, true);
                    words
                })
                .clone(),
        )
    }

    fn commit(
        &self,
        cells: &mut Cells,
        missing: Vec<(u32, Arc<super::resident::Cell>)>,
        work: &mut Work,
    ) -> Result<(), Error> {
        if missing.is_empty() {
            return Ok(());
        }
        // Indexed admission supplies sorted unique rows. Batch only adjacent
        // unpublished words, never an old word or an untouched sparse hole.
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
            let write_offset = u64::from(missing[begin].0) * 4;
            match &self.0.storage {
                Storage::Slab { offset, .. } => self.0.heap.upload_array(*offset + write_offset, &words)?,
                Storage::Owned(buffer) => buffer.as_ref().unwrap().upload(write_offset, &words)?,
            }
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
        match &mut self.storage {
            Storage::Slab { offset, class } => self.heap.free_array(*offset, *class),
            Storage::Owned(buffer) => {
                if let Some(buffer) = buffer.take() {
                    self.heap.owner.recycle_buffer(Kind::DescriptorHeap, buffer);
                }
            }
        }
    }
}

// Sparse ordinal pages keep untouched cell leases in place.
const PAGE: u32 = 64;

#[derive(Default)]
struct Cells {
    pages: Vec<Entries>,
}

struct Entries {
    number: u32,
    present: u64,
    cells: Vec<Arc<Cell>>,
}

impl Cells {
    fn get(&self, element: u32) -> Option<&Arc<Cell>> {
        let at = self
            .pages
            .binary_search_by_key(&(element / PAGE), |p| p.number)
            .ok()?;
        let page = &self.pages[at];
        let bit = 1u64 << (element % PAGE);
        (page.present & bit != 0)
            .then(|| &page.cells[(page.present & (bit - 1)).count_ones() as usize])
    }

    /// Only newly published, sorted unique ordinals enter this owner.
    /// A page moves at most its own 64 cell references, never the whole table.
    fn insert(&mut self, values: Vec<(u32, Arc<Cell>)>) -> usize {
        let mut added = 0;
        let mut values = values.into_iter().peekable();
        while let Some(&(element, _)) = values.peek() {
            let number = element / PAGE;
            let at = match self.pages.binary_search_by_key(&number, |p| p.number) {
                Ok(at) => at,
                Err(at) => {
                    let before = self.pages.capacity();
                    self.pages.insert(
                        at,
                        Entries {
                            number,
                            present: 0,
                            cells: Vec::new(),
                        },
                    );
                    added += (self.pages.capacity() - before) * size_of::<Entries>();
                    at
                }
            };
            let page = &mut self.pages[at];
            let before = page.cells.capacity();
            while values.peek().is_some_and(|(e, _)| *e / PAGE == number) {
                let (element, cell) = values.next().unwrap();
                let bit = 1u64 << (element % PAGE);
                debug_assert_eq!(page.present & bit, 0);
                let at = (page.present & (bit - 1)).count_ones() as usize;
                page.cells.insert(at, cell);
                page.present |= bit;
            }
            added += (page.cells.capacity() - before) * size_of::<Arc<Cell>>();
        }
        added
    }
}
