//! One table generation publishes each ordinal once. Original scalar owners
//! nominate generations; current selections independently qualify every cell.
use super::{
    GraphicsHeapPlan, HeapDescriptor, RetainedDevice,
    resident::{ARRAY_BYTES, Cell, ResidentHeap},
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
    Slab {
        slab: usize,
        offset: u64,
        class: usize,
    },
    Owned(Option<Buffer>),
}

#[derive(Clone)]
enum ArrayOwner {
    Table(Arc<Array>),
    Singleton(Arc<Cell>),
}

#[derive(Clone)]
pub struct GraphicsHeapArray(ArrayOwner, Weak<GraphicsHeapArrayOwner>);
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
    #[inline]
    pub(super) fn singleton(device: &RetainedDevice, cell: Arc<Cell>) -> Result<Self, Error> {
        let _ = cell.singleton_slot(device)?;
        Ok(Self(ArrayOwner::Singleton(cell), Weak::new()))
    }

    #[inline]
    fn table(&self) -> &Arc<Array> {
        match &self.0 {
            ArrayOwner::Table(array) => array,
            ArrayOwner::Singleton(_) => unreachable!("table operation on singleton array"),
        }
    }

    #[inline]
    fn same_table(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (ArrayOwner::Table(a), ArrayOwner::Table(b)) => Arc::ptr_eq(a, b),
            (ArrayOwner::Singleton(a), ArrayOwner::Singleton(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }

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
        let (storage, address, bytes) =
            if let Some((slab, offset, bytes, class, address)) = heap.alloc_array(device, size) {
                if retained {
                    heap.arrays.fetch_add(bytes, Ordering::Relaxed);
                }
                (Storage::Slab { slab, offset, class }, address, bytes)
            } else {
                let estimate = size.max(256).next_power_of_two();
                if retained
                    && heap.arrays.load(Ordering::Relaxed).saturating_add(estimate) > ARRAY_BYTES
                {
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
        let metadata = (std::mem::size_of::<Array>() + 2 * std::mem::size_of::<usize>()) as u64;
        Ok(Some(Self(
            ArrayOwner::Table(Arc::new(Array {
                heap,
                storage,
                address,
                count,
                cells: Mutex::new(Cells::default()),
                complete_words: OnceLock::new(),
                retained,
                bytes,
                metadata: AtomicU64::new(metadata),
            })),
            Weak::new(),
        )))
    }
    pub(super) fn address(&self) -> u64 {
        match &self.0 {
            ArrayOwner::Table(array) => array.address,
            ArrayOwner::Singleton(cell) => cell.singleton_cached().address,
        }
    }
    pub(super) fn heap(&self) -> &Arc<ResidentHeap> {
        match &self.0 {
            ArrayOwner::Table(array) => &array.heap,
            ArrayOwner::Singleton(cell) => &cell.heap,
        }
    }
    pub(super) fn count(&self) -> u32 {
        match &self.0 {
            ArrayOwner::Table(array) => array.count,
            ArrayOwner::Singleton(_) => 1,
        }
    }
    pub fn allocation_bytes(&self) -> u64 {
        match &self.0 {
            ArrayOwner::Table(array) => array.bytes,
            ArrayOwner::Singleton(_) => 0,
        }
    }
    pub fn metadata_bytes(&self) -> usize {
        match &self.0 {
            ArrayOwner::Table(array) => array.metadata.load(Ordering::Relaxed) as usize,
            ArrayOwner::Singleton(_) => 0,
        }
    }
    /// Omitted ordinals must remain impossible for this invocation to consume.
    /// Their earlier published bytes grant neither target ownership nor admission.
    /// A changed selected descriptor is a conflict and needs another generation.
    pub(super) fn publish_fresh(
        &self,
        rows: &[(u32, &HeapDescriptor)],
        projected: &mut Option<Vec<(u32, u32)>>,
    ) -> Result<Publication, Error> {
        let array = self.table();
        if let Some(words) = projected.as_mut() {
            words.clear();
            words.reserve(rows.len());
        }
        let mut missing = Vec::with_capacity(rows.len());
        for &(element, descriptor) in rows {
            if element >= array.count || descriptor.owner != array.heap.owner.owner {
                return Err(Error::Pipeline);
            }
            let Some(cell) = array.heap.cell(descriptor)? else {
                return Ok(Publication::Full);
            };
            if let Some(words) = projected.as_mut() {
                words.push((element, cell.offset));
            }
            missing.push((element, cell));
        }
        self.upload_runs(array, &missing)?;
        let mut cells = array.cells.lock().unwrap_or_else(|p| p.into_inner());
        let added = cells.insert_fresh(missing);
        if added != 0 {
            array.metadata.fetch_add(added as u64, Ordering::Relaxed);
        }
        Ok(Publication::Ready)
    }

    pub(super) fn publish_selected(
        &self,
        rows: &[(u32, &HeapDescriptor)],
        projected: &mut Option<Vec<(u32, u32)>>,
    ) -> Result<Publication, Error> {
        let array = self.table();
        if let Some(words) = projected.as_mut() {
            words.clear();
        }
        let mut cells = array.cells.lock().unwrap_or_else(|p| p.into_inner());
        let mut missing = Vec::new();
        let shared = array.heap.shared;
        for &(element, descriptor) in rows {
            if element >= array.count || descriptor.owner != array.heap.owner.owner {
                return Err(Error::Pipeline);
            }
            let offset = match cells.get(element) {
                Some(cell)
                    if (shared
                        && descriptor
                            .resident
                            .get()
                            .is_some_and(|res| Arc::ptr_eq(cell, res)))
                        || cell.matches(descriptor) =>
                {
                    cell.offset
                }
                Some(_) => return Ok(Publication::Conflict),
                None => {
                    let Some(cell) = array.heap.cell(descriptor)? else {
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
        self.commit(array, &mut cells, missing)?;
        Ok(Publication::Ready)
    }

    pub(super) fn complete_words(&self) -> Option<Arc<[(u32, u32)]>> {
        match &self.0 {
            ArrayOwner::Singleton(cell) => cell.singleton_cached().words.clone(),
            ArrayOwner::Table(array) => {
                if !array.heap.shared || array.count as usize > super::TAPE_COMPLETE {
                    return None;
                }
                Some(
                    array
                        .complete_words
                        .get_or_init(|| {
                            let cells = array.cells.lock().unwrap_or_else(|p| p.into_inner());
                            let words: Arc<[(u32, u32)]> = (0..array.count)
                                .map(|i| (i, cells.get(i).expect("complete ordinal table").offset))
                                .collect();
                            let bytes = std::mem::size_of_val(&*words) as u64;
                            array.metadata.fetch_add(bytes, Ordering::Relaxed);
                            words
                        })
                        .clone(),
                )
            }
        }
    }

    fn upload_runs(
        &self,
        array: &Array,
        missing: &[(u32, Arc<super::resident::Cell>)],
    ) -> Result<(), Error> {
        if missing.is_empty() {
            return Ok(());
        }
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
            match &array.storage {
                Storage::Slab { slab, offset, .. } => {
                    array.heap.upload_array(*slab, *offset + write_offset, &words)?
                }
                Storage::Owned(buffer) => buffer.as_ref().unwrap().upload(write_offset, &words)?,
            }
            begin = end;
        }
        Ok(())
    }

    fn commit(
        &self,
        array: &Array,
        cells: &mut Cells,
        missing: Vec<(u32, Arc<super::resident::Cell>)>,
    ) -> Result<(), Error> {
        if missing.is_empty() {
            return Ok(());
        }
        self.upload_runs(array, &missing)?;
        let added = cells.insert(missing);
        if added != 0 {
            array.metadata.fetch_add(added as u64, Ordering::Relaxed);
        }
        Ok(())
    }
}
impl Drop for Array {
    fn drop(&mut self) {
        if self.retained {
            self.heap.arrays.fetch_sub(self.bytes, Ordering::Relaxed);
        }
        match &mut self.storage {
            Storage::Slab {
                slab,
                offset,
                class,
            } => self.heap.free_array(*slab, *offset, *class),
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

    fn insert_fresh(&mut self, values: Vec<(u32, Arc<Cell>)>) -> usize {
        debug_assert!(self.pages.is_empty());
        if values.is_empty() {
            return 0;
        }
        let mut added = 0;
        let mut values = values.into_iter().peekable();
        while let Some(&(first, _)) = values.peek() {
            let number = first / PAGE;
            let mut present = 0u64;
            let mut cells = Vec::new();
            while let Some(&(element, _)) = values.peek() {
                if element / PAGE != number {
                    break;
                }
                let (element, cell) = values.next().unwrap();
                let bit = 1u64 << (element % PAGE);
                debug_assert_eq!(present & bit, 0);
                present |= bit;
                cells.push(cell);
            }
            added += cells.capacity() * size_of::<Arc<Cell>>();
            self.pages.push(Entries {
                number,
                present,
                cells,
            });
        }
        added += self.pages.capacity() * size_of::<Entries>();
        added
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
