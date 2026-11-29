//! Immutable descriptor cells shared by their original encoding and readers.
//! A cell contains bytes, never resource authority. Targets belong to launches.
use super::{HeapDescriptor, RetainedDevice};
use crate::{
    Error,
    gpu::{
        buffer::Buffer,
        descriptor_heap::{AddressRange, Bytes},
        game::{buffer_pool::Kind, submission::DeviceLifetime},
    },
};
use ash::vk;
use std::sync::{Arc, Mutex, OnceLock, RwLock, atomic::AtomicU64};

const RESOURCE_BYTES: u64 = 128 * 1024 * 1024;
const SAMPLER_BYTES: u64 = 16 * 1024 * 1024;
pub(super) const ARRAY_BYTES: u64 = 512 * 1024 * 1024;
const ARRAY_SLAB_BYTES: u64 = 32 * 1024 * 1024;
const MAX_ARRAY_SLABS: usize = (ARRAY_BYTES / ARRAY_SLAB_BYTES) as usize;
const SLAB_MIN_SHIFT: u32 = 4;
const SLAB_MAX_SHIFT: u32 = 20;
const SLAB_CLASSES: usize = (SLAB_MAX_SHIFT - SLAB_MIN_SHIFT + 1) as usize;

struct ArraySlab {
    buffer: Option<Buffer>,
    base_offset: u64,
    base_address: u64,
    arena: Mutex<SlabArena>,
}

impl ArraySlab {
    fn new(device: &RetainedDevice) -> Result<Self, Error> {
        let buf = device
            .owner
            .descriptor_heap_buffer(device.physical, ARRAY_SLAB_BYTES)?;
        let raw = buf.device_address(device.device());
        let address = align(raw, 4)?;
        if raw == 0 {
            device.owner.recycle_buffer(Kind::DescriptorHeap, buf);
            return Err(Error::Memory);
        }
        let base_offset = address - raw;
        let end = buf
            .allocation_size
            .saturating_sub(base_offset)
            .min(ARRAY_SLAB_BYTES);
        Ok(Self {
            buffer: Some(buf),
            base_offset,
            base_address: address,
            arena: Mutex::new(SlabArena {
                next: 0,
                end,
                free: std::array::from_fn(|_| Vec::new()),
            }),
        })
    }

    fn alloc(&self, block_bytes: u64, class: usize) -> Option<(u64, u64)> {
        let mut arena = self.arena.lock().unwrap_or_else(|p| p.into_inner());
        let offset = if let Some(offset) = arena.free[class].pop() {
            offset
        } else if arena.next.checked_add(block_bytes)? <= arena.end {
            let offset = arena.next;
            arena.next += block_bytes;
            offset
        } else {
            return None;
        };
        Some((offset, self.base_address + offset))
    }
}

struct SlabArena {
    next: u64,
    end: u64,
    free: [Vec<u64>; SLAB_CLASSES],
}

pub(in crate::gpu::game) struct ResidentHeap {
    pub(super) owner: Arc<DeviceLifetime>,
    buffers: [Option<Buffer>; 2],
    pub(super) ranges: [AddressRange; 2],
    // Byte offset of each aligned range inside its backing buffer.
    bases: [u64; 2],
    pub(super) empty_indices: u64,
    arenas: Mutex<[Arena; 2]>,
    array_slabs: RwLock<Vec<ArraySlab>>,
    pub(super) arrays: AtomicU64,
    pub(super) shared: bool,
}
struct Arena {
    next: u64,
    stride: u64,
    end: u64,
    free: Vec<u32>,
}
pub(super) struct SingletonSlot {
    pub(super) slab: Option<(usize, u64, usize)>,
    pub(super) owned: Option<Buffer>,
    pub(super) address: u64,
    pub(super) words: Option<Arc<[(u32, u32)]>>,
}
pub(super) struct Cell {
    pub(super) heap: Arc<ResidentHeap>,
    pub(super) offset: u32,
    kind: vk::DescriptorType,
    bytes: Arc<Bytes>,
    pub(super) complete: super::array::CompleteTables,
    singleton: OnceLock<SingletonSlot>,
}
impl Cell {
    pub(super) fn matches(&self, descriptor: &HeapDescriptor) -> bool {
        self.kind == descriptor.kind
            && (Arc::ptr_eq(&self.bytes, &descriptor.bytes)
                || self.bytes.as_slice() == descriptor.bytes.as_slice())
    }

    #[inline]
    pub(super) fn singleton_slot(
        &self,
        device: &RetainedDevice,
    ) -> Result<&SingletonSlot, Error> {
        if let Some(slot) = self.singleton.get() {
            return Ok(slot);
        }
        let bytes_4 = self.offset.to_ne_bytes();
        let slot = if let Some((slab, offset, _, class, address)) =
            self.heap.alloc_array(device, 4)
        {
            if let Err(err) = self.heap.upload_array(slab, offset, &bytes_4) {
                self.heap.free_array(slab, offset, class);
                return Err(err);
            }
            SingletonSlot {
                slab: Some((slab, offset, class)),
                owned: None,
                address,
                words: self.heap.shared.then(|| Arc::from([(0u32, self.offset)])),
            }
        } else {
            let buffer = device.owner.descriptor_heap_buffer(device.physical, 4)?;
            let address = buffer.device_address(device.device());
            if address == 0 || address % 4 != 0 {
                device.owner.recycle_buffer(Kind::DescriptorHeap, buffer);
                return Err(Error::Memory);
            }
            if let Err(err) = buffer.upload(0, &bytes_4) {
                device.owner.recycle_buffer(Kind::DescriptorHeap, buffer);
                return Err(err);
            }
            SingletonSlot {
                slab: None,
                owned: Some(buffer),
                address,
                words: self.heap.shared.then(|| Arc::from([(0u32, self.offset)])),
            }
        };
        if let Err(mut unused) = self.singleton.set(slot) {
            if let Some((slab, offset, class)) = unused.slab.take() {
                self.heap.free_array(slab, offset, class);
            } else if let Some(buffer) = unused.owned.take() {
                self.heap.owner.recycle_buffer(Kind::DescriptorHeap, buffer);
            }
        }
        Ok(self.singleton.get().unwrap())
    }

    #[inline]
    pub(super) fn singleton_cached(&self) -> &SingletonSlot {
        self.singleton
            .get()
            .expect("singleton slot initialized before array creation")
    }
}
impl Drop for Cell {
    fn drop(&mut self) {
        if let Some(mut slot) = self.singleton.take() {
            if let Some((slab, offset, class)) = slot.slab.take() {
                self.heap.free_array(slab, offset, class);
            } else if let Some(buffer) = slot.owned.take() {
                self.heap.owner.recycle_buffer(Kind::DescriptorHeap, buffer);
            }
        }
        let i = usize::from(self.kind == vk::DescriptorType::SAMPLER);
        self.heap.arenas.lock().unwrap_or_else(|p| p.into_inner())[i]
            .free
            .push(self.offset);
    }
}
fn align(value: u64, alignment: u64) -> Result<u64, Error> {
    value
        .checked_add(alignment - 1)
        .map(|v| v & !(alignment - 1))
        .ok_or(Error::Memory)
}
impl RetainedDevice {
    pub(super) fn resident_heap(&self) -> Result<Arc<ResidentHeap>, Error> {
        let mut slot = self
            .owner
            .resident_descriptors
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if let Some(heap) = slot.upgrade() {
            return Ok(heap);
        }
        let p = &self.graphics_heap()?.properties;
        let heap = ResidentHeap::new(
            self,
            [
                RESOURCE_BYTES.min(p.max_resource_size),
                SAMPLER_BYTES.min(p.max_sampler_size),
            ],
            true,
        )?;
        *slot = Arc::downgrade(&heap);
        eprintln!(
            "vk.resident_heap max_push_data={} resource_bytes={} sampler_bytes={} array_budget_bytes={ARRAY_BYTES} image_descriptor_bytes={} sampler_descriptor_bytes={} buffer_descriptor_bytes={}",
            p.max_push_data,
            heap.ranges[0].size,
            heap.ranges[1].size,
            p.image_size,
            p.sampler_size,
            p.buffer_size
        );
        Ok(heap)
    }
}
impl ResidentHeap {
    pub(super) fn new(
        device: &RetainedDevice,
        sizes: [u64; 2],
        shared: bool,
    ) -> Result<Arc<Self>, Error> {
        let p = &device.graphics_heap()?.properties;
        let resource_alignment = p
            .image_descriptor_alignment
            .max(p.buffer_descriptor_alignment);
        let strides = [
            align(p.image_size.max(p.buffer_size), resource_alignment)?,
            p.sampler_size,
        ];
        let reserved = [p.resource_reserved, p.sampler_reserved];
        let alignments = [p.resource_alignment, p.sampler_alignment];
        let array_slabs = if shared {
            vec![ArraySlab::new(device)?]
        } else {
            Vec::new()
        };
        let mut heap = Self {
            owner: device.owner.clone(),
            buffers: [None, None],
            ranges: [AddressRange {
                address: 0,
                size: 0,
            }; 2],
            bases: [0; 2],
            empty_indices: 0,
            arenas: Mutex::new(std::array::from_fn(|_| Arena {
                next: 0,
                stride: 1,
                end: 0,
                free: Vec::new(),
            })),
            array_slabs: RwLock::new(array_slabs),
            arrays: AtomicU64::new(0),
            shared,
        };
        for i in 0..2 {
            let size = sizes[i].max(reserved[i].checked_add(strides[i]).ok_or(Error::Memory)?);
            let maximum = if i == 0 {
                p.max_resource_size
            } else {
                p.max_sampler_size
            };
            if size > maximum || size > u64::from(u32::MAX) {
                return Err(Error::Memory);
            }
            let allocation = size.checked_add(alignments[i] - 1).ok_or(Error::Memory)?;
            heap.buffers[i] = Some(
                device
                    .owner
                    .descriptor_heap_buffer(device.physical, allocation)?,
            );
            let raw = heap.buffers[i]
                .as_ref()
                .unwrap()
                .device_address(device.device());
            let address = align(raw, alignments[i])?;
            if raw == 0 {
                return Err(Error::Memory);
            }
            heap.ranges[i] = AddressRange { address, size };
            heap.bases[i] = address - raw;
            let first = if i == 0 {
                // A proven-unconsumed binding still has a valid one-word
                // uniform index range, matching the old sparse extent of one.
                // This word is outside the implementation-reserved range.
                let offset = align(reserved[i], 4)?;
                heap.empty_indices = address + offset;
                heap.buffers[i]
                    .as_ref()
                    .unwrap()
                    .upload(address - raw + offset, &0u32.to_ne_bytes())?;
                offset.checked_add(4).ok_or(Error::Memory)?
            } else {
                reserved[i]
            };
            heap.arenas.get_mut().unwrap()[i] = Arena {
                next: align(first, strides[i])?,
                stride: strides[i],
                end: size,
                free: Vec::new(),
            };
        }
        Ok(Arc::new(heap))
    }
    pub(super) fn private(
        device: &RetainedDevice,
        rows: &[(u32, u32, &HeapDescriptor)],
    ) -> Result<Arc<Self>, Error> {
        let p = &device.graphics_heap()?.properties;
        let strides = [
            align(
                p.image_size.max(p.buffer_size),
                p.image_descriptor_alignment
                    .max(p.buffer_descriptor_alignment),
            )?,
            p.sampler_size,
        ];
        let mut sizes = [
            align(
                align(p.resource_reserved, 4)?
                    .checked_add(4)
                    .ok_or(Error::Memory)?,
                strides[0],
            )?,
            align(p.sampler_reserved, strides[1])?,
        ];
        for (_, _, d) in rows {
            let i = usize::from(d.kind == vk::DescriptorType::SAMPLER);
            sizes[i] = sizes[i].checked_add(strides[i]).ok_or(Error::Memory)?;
        }
        Self::new(device, sizes, false)
    }
    pub(super) fn allocation_bytes(&self) -> u64 {
        self.buffers
            .iter()
            .flatten()
            .map(|b| b.allocation_size)
            .sum::<u64>()
            + self
                .array_slabs
                .read()
                .unwrap_or_else(|p| p.into_inner())
                .iter()
                .filter_map(|s| s.buffer.as_ref())
                .map(|b| b.allocation_size)
                .sum::<u64>()
    }

    pub(super) fn alloc_array(
        &self,
        device: &RetainedDevice,
        size: u64,
    ) -> Option<(usize, u64, u64, usize, u64)> {
        if !self.shared {
            return None;
        }
        let block_bytes = size.max(1 << SLAB_MIN_SHIFT).next_power_of_two();
        if block_bytes > (1 << SLAB_MAX_SHIFT) {
            return None;
        }
        let class = (block_bytes.trailing_zeros() - SLAB_MIN_SHIFT) as usize;
        let current_len = {
            let slabs = self.array_slabs.read().unwrap_or_else(|p| p.into_inner());
            for (idx, slab) in slabs.iter().enumerate() {
                if let Some((offset, address)) = slab.alloc(block_bytes, class) {
                    return Some((idx, offset, block_bytes, class, address));
                }
            }
            slabs.len()
        };
        if current_len >= MAX_ARRAY_SLABS {
            return None;
        }
        let mut slabs = self.array_slabs.write().unwrap_or_else(|p| p.into_inner());
        for (idx, slab) in slabs.iter().enumerate().skip(current_len) {
            if let Some((offset, address)) = slab.alloc(block_bytes, class) {
                return Some((idx, offset, block_bytes, class, address));
            }
        }
        if slabs.len() >= MAX_ARRAY_SLABS {
            return None;
        }
        let slab = ArraySlab::new(device).ok()?;
        let (offset, address) = slab.alloc(block_bytes, class)?;
        let idx = slabs.len();
        slabs.push(slab);
        Some((idx, offset, block_bytes, class, address))
    }

    pub(super) fn free_array(&self, slab_idx: usize, offset: u64, class: usize) {
        let slabs = self.array_slabs.read().unwrap_or_else(|p| p.into_inner());
        if let Some(slab) = slabs.get(slab_idx) {
            slab.arena
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .free[class]
                .push(offset);
        }
    }

    pub(super) fn upload_array(
        &self,
        slab_idx: usize,
        offset: u64,
        bytes: &[u8],
    ) -> Result<(), Error> {
        let slabs = self.array_slabs.read().unwrap_or_else(|p| p.into_inner());
        let slab = &slabs[slab_idx];
        slab.buffer
            .as_ref()
            .unwrap()
            .upload(slab.base_offset + offset, bytes)
    }
    #[inline]
    pub(super) fn cell(
        self: &Arc<Self>,
        descriptor: &HeapDescriptor,
    ) -> Result<Option<Arc<Cell>>, Error> {
        if descriptor.owner != self.owner.owner {
            return Err(Error::Device);
        }
        if self.shared
            && let Some(cell) = descriptor.resident.get()
            && Arc::ptr_eq(self, &cell.heap)
        {
            return Ok(Some(cell.clone()));
        }
        let i = usize::from(descriptor.kind == vk::DescriptorType::SAMPLER);
        let mut arenas = self.arenas.lock().unwrap_or_else(|p| p.into_inner());
        let arena = &mut arenas[i];
        let offset = if let Some(offset) = arena.free.pop() {
            offset
        } else {
            let Some(end) = arena
                .next
                .checked_add(arena.stride)
                .filter(|end| *end <= arena.end)
            else {
                return Ok(None);
            };
            let offset = arena.next as u32;
            arena.next = end;
            offset
        };
        // The slot is exclusively ours once popped; write it without the lock.
        drop(arenas);
        let buffer = self.buffers[i].as_ref().unwrap();
        if let Err(error) = buffer.upload(self.bases[i] + u64::from(offset), descriptor.bytes.as_slice()) {
            self.arenas.lock().unwrap_or_else(|p| p.into_inner())[i].free.push(offset);
            return Err(error);
        }
        let cell = Arc::new(Cell {
            heap: self.clone(),
            offset,
            kind: descriptor.kind,
            bytes: descriptor.bytes.clone(),
            complete: Default::default(),
            singleton: OnceLock::new(),
        });
        if self.shared {
            // Concurrent first use may publish another cell. Only the winner
            // becomes the encoding's stable cell; this unused cell is released.
            Ok(Some(descriptor.resident.get_or_init(|| cell).clone()))
        } else {
            Ok(Some(cell))
        }
    }
}
impl Drop for ResidentHeap {
    fn drop(&mut self) {
        for slab in self.array_slabs.get_mut().unwrap_or_else(|p| p.into_inner()) {
            if let Some(buffer) = slab.buffer.take() {
                self.owner.recycle_buffer(Kind::DescriptorHeap, buffer);
            }
        }
        for buffer in &mut self.buffers {
            if let Some(buffer) = buffer.take() {
                self.owner.recycle_buffer(Kind::DescriptorHeap, buffer);
            }
        }
    }
}
