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
use std::sync::{Arc, Mutex, atomic::AtomicU64};

const RESOURCE_BYTES: u64 = 60 * 1024 * 1024;
const SAMPLER_BYTES: u64 = 4 * 1024 * 1024;
pub(super) const ARRAY_BYTES: u64 = 64 * 1024 * 1024;
const ARRAY_SLAB_BYTES: u64 = 8 * 1024 * 1024;
const SLAB_MIN_SHIFT: u32 = 4;
const SLAB_MAX_SHIFT: u32 = 20;
const SLAB_CLASSES: usize = (SLAB_MAX_SHIFT - SLAB_MIN_SHIFT + 1) as usize;

struct ArraySlab {
    buffer: Option<Buffer>,
    base_offset: u64,
    base_address: u64,
    arena: Mutex<SlabArena>,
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
    array_slab: Option<ArraySlab>,
    pub(super) arrays: AtomicU64,
    pub(super) shared: bool,
}
struct Arena {
    next: u64,
    stride: u64,
    end: u64,
    free: Vec<u32>,
}
pub(super) struct Cell {
    pub(super) heap: Arc<ResidentHeap>,
    pub(super) offset: u32,
    kind: vk::DescriptorType,
    bytes: Arc<Bytes>,
    pub(super) complete: super::array::CompleteTables,
}
impl Cell {
    pub(super) fn matches(&self, descriptor: &HeapDescriptor) -> bool {
        self.kind == descriptor.kind
            && (Arc::ptr_eq(&self.bytes, &descriptor.bytes)
                || self.bytes.as_slice() == descriptor.bytes.as_slice())
    }
}
impl Drop for Cell {
    fn drop(&mut self) {
        let i = usize::from(self.kind == vk::DescriptorType::SAMPLER);
        self.heap.arenas.lock().unwrap_or_else(|p| p.into_inner())[i]
            .free
            .push(self.offset);
        super::stats::cell_retired();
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
        let array_slab = if shared {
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
            super::stats::heap_storage(buf.allocation_size, true, true);
            Some(ArraySlab {
                buffer: Some(buf),
                base_offset,
                base_address: address,
                arena: Mutex::new(SlabArena {
                    next: 0,
                    end,
                    free: std::array::from_fn(|_| Vec::new()),
                }),
            })
        } else {
            None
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
            array_slab,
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
            super::stats::heap_storage(
                heap.buffers[i].as_ref().unwrap().allocation_size,
                true,
                shared,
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
                .array_slab
                .as_ref()
                .and_then(|s| s.buffer.as_ref())
                .map_or(0, |b| b.allocation_size)
    }

    pub(super) fn alloc_array(&self, size: u64) -> Option<(u64, u64, usize, u64)> {
        let slab = self.array_slab.as_ref()?;
        let block_bytes = size.max(1 << SLAB_MIN_SHIFT).next_power_of_two();
        if block_bytes > (1 << SLAB_MAX_SHIFT) {
            return None;
        }
        let class = (block_bytes.trailing_zeros() - SLAB_MIN_SHIFT) as usize;
        let mut arena = slab.arena.lock().unwrap_or_else(|p| p.into_inner());
        let offset = if let Some(offset) = arena.free[class].pop() {
            offset
        } else if arena.next.checked_add(block_bytes)? <= arena.end {
            let offset = arena.next;
            arena.next += block_bytes;
            offset
        } else {
            return None;
        };
        Some((offset, block_bytes, class, slab.base_address + offset))
    }

    pub(super) fn free_array(&self, offset: u64, class: usize) {
        if let Some(slab) = self.array_slab.as_ref() {
            slab.arena
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .free[class]
                .push(offset);
        }
    }

    pub(super) fn upload_array(&self, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        let slab = self.array_slab.as_ref().expect("slab array backing");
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
                super::stats::cell_refused();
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
        super::stats::cell_published(self.shared);
        let cell = Arc::new(Cell {
            heap: self.clone(),
            offset,
            kind: descriptor.kind,
            bytes: descriptor.bytes.clone(),
            complete: Default::default(),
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
        if let Some(slab) = self.array_slab.as_mut()
            && let Some(buffer) = slab.buffer.take()
        {
            super::stats::heap_storage(buffer.allocation_size, false, self.shared);
            self.owner.recycle_buffer(Kind::DescriptorHeap, buffer);
        }
        for buffer in &mut self.buffers {
            if let Some(buffer) = buffer.take() {
                super::stats::heap_storage(buffer.allocation_size, false, self.shared);
                self.owner.recycle_buffer(Kind::DescriptorHeap, buffer);
            }
        }
    }
}
