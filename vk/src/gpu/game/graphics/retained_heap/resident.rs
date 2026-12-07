//! One global device-resident VK_EXT_descriptor_heap for ABI v5 direct slots,
//! sideband tables (`tic_meta`, `tsc_policy`), and fixed indirect storage cells.
use super::{HeapDescriptor, RetainedDevice};
use crate::{
    Error,
    gpu::{
        buffer::Buffer,
        descriptor_heap::AddressRange,
        game::{buffer_pool::Kind, submission::DeviceLifetime},
    },
};
use ash::vk;
use std::collections::BTreeMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU32, Ordering},
};

static IMAGE_SLOTS: AtomicU32 = AtomicU32::new(0);
static SAMPLER_SLOTS: AtomicU32 = AtomicU32::new(0);

/// Reserve three slices (sampled, array, storage) and return the sampled base.
pub fn reserve_image_pool(count: u32) -> u32 {
    IMAGE_SLOTS.fetch_add(count.saturating_mul(3), Ordering::Relaxed)
}

/// Reserve an exact number of contiguous direct image descriptor slots.
pub fn reserve_image_slots(slots: u32) -> u32 {
    IMAGE_SLOTS.fetch_add(slots, Ordering::Relaxed)
}

/// Reserve float and integer slots and return the float base.
pub fn reserve_sampler_pool(count: u32) -> u32 {
    SAMPLER_SLOTS.fetch_add(count.saturating_mul(2), Ordering::Relaxed)
}

fn image_slots() -> u32 {
    IMAGE_SLOTS.load(Ordering::Relaxed)
}

fn sampler_slots() -> u32 {
    SAMPLER_SLOTS.load(Ordering::Relaxed)
}

const RESOURCE_BYTES: u64 = 128 * 1024 * 1024;
const SAMPLER_BYTES: u64 = 16 * 1024 * 1024;

pub(in crate::gpu::game) struct ResidentHeap {
    pub(super) owner: Arc<DeviceLifetime>,
    buffers: [Option<Buffer>; 2],
    pub(super) ranges: [AddressRange; 2],
    // Byte offset of each aligned range inside its backing buffer.
    bases: [u64; 2],
    pub(super) empty_indices: u64,
    arenas: Mutex<[Arena; 2]>,
    direct_origin: [u64; 2],
    direct_limit: Mutex<[u64; 2]>,
    null_bytes: Mutex<[Option<Arc<[u8]>>; 2]>,
    sidebands: Mutex<BTreeMap<(u8, u32), Sideband>>,
    retired_sidebands: Mutex<Vec<Buffer>>,
}

struct Arena {
    /// Fixed indirect cells (non-runtime storage images) grow down from `end`.
    /// Direct pool slots grow up from `floor`.
    bump: u64,
    floor: u64,
    stride: u64,
    free: Vec<u32>,
}

/// Owned fixed-binding descriptor cell in the downward indirect arena.
pub(super) struct ResidentCell {
    heap: Arc<ResidentHeap>,
    pub(super) offset: u32,
    sampler: bool,
}

impl Drop for ResidentCell {
    fn drop(&mut self) {
        let i = usize::from(self.sampler);
        self.heap.arenas.lock().unwrap_or_else(|p| p.into_inner())[i]
            .free
            .push(self.offset);
    }
}

pub(super) fn direct_map(
    props: &crate::gpu::descriptor_heap::Properties,
    sampler: bool,
) -> Result<(u32, u32), Error> {
    let stride = if sampler {
        props.sampler_size
    } else {
        align(
            props.image_size.max(props.buffer_size),
            props
                .image_descriptor_alignment
                .max(props.buffer_descriptor_alignment),
        )?
    };
    let first = if sampler {
        props.sampler_reserved
    } else {
        align(props.resource_reserved, 4)?
            .checked_add(4)
            .ok_or(Error::Memory)?
    };
    let origin = align(first, stride)?;
    Ok((
        u32::try_from(origin).map_err(|_| Error::Memory)?,
        u32::try_from(stride).map_err(|_| Error::Memory)?,
    ))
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
        if let Some(heap) = slot.as_ref() {
            return Ok(heap.clone());
        }
        let p = &self.graphics_heap()?.properties;
        let heap = ResidentHeap::new(
            self,
            [
                RESOURCE_BYTES.min(p.max_resource_size),
                SAMPLER_BYTES.min(p.max_sampler_size),
            ],
        )?;
        heap.ensure_direct(self)?;
        *slot = Some(heap.clone());
        eprintln!(
            "vk.resident_heap max_push_data={} resource_bytes={} sampler_bytes={} image_descriptor_bytes={} sampler_descriptor_bytes={} buffer_descriptor_bytes={}",
            p.max_push_data,
            heap.ranges[0].size,
            heap.ranges[1].size,
            p.image_size,
            p.sampler_size,
            p.buffer_size
        );
        Ok(heap)
    }

    pub fn direct_place(
        &self,
        sampler: bool,
        index: u32,
        descriptor: &HeapDescriptor,
    ) -> Result<(), Error> {
        self.resident_heap()?
            .direct_place(sampler, index, descriptor)
    }

    pub fn direct_clear(&self, sampler: bool, index: u32) -> Result<(), Error> {
        self.resident_heap()?.direct_clear(sampler, index)
    }

    pub fn direct_sideband(&self, sampler: bool, base: u32, bytes: u64) -> Result<u64, Error> {
        self.resident_heap()?
            .direct_sideband(self, sampler, base, bytes)
    }

    pub fn direct_sideband_write(
        &self,
        sampler: bool,
        base: u32,
        offset: u64,
        bytes: &[u8],
    ) -> Result<(), Error> {
        self.resident_heap()?
            .direct_sideband_write(self, sampler, base, offset, bytes)
    }
}

struct Sideband {
    buffer: Option<Buffer>,
    address: u64,
    base_offset: u64,
    size: u64,
}

impl ResidentHeap {
    fn new(device: &RetainedDevice, sizes: [u64; 2]) -> Result<Arc<Self>, Error> {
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
                bump: 0,
                floor: 0,
                stride: 1,
                free: Vec::new(),
            })),
            direct_origin: [0; 2],
            direct_limit: Mutex::new([0; 2]),
            null_bytes: Mutex::new([None, None]),
            sidebands: Mutex::new(BTreeMap::new()),
            retired_sidebands: Mutex::new(Vec::new()),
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
            let origin = align(first, strides[i])?;
            heap.arenas.get_mut().unwrap()[i] = Arena {
                bump: size,
                floor: origin,
                stride: strides[i],
                free: Vec::new(),
            };
            heap.direct_origin[i] = origin;
            heap.direct_limit.get_mut().unwrap()[i] = origin;
        }
        Ok(Arc::new(heap))
    }

    pub(super) fn identity(self: &Arc<Self>) -> usize {
        Arc::as_ptr(self) as usize
    }

    pub(super) unsafe fn bind_heap(&self, command: vk::CommandBuffer, same_heap: bool) {
        if same_heap {
            return;
        }
        let heap = &self
            .owner
            .logical
            .native_graphics
            .as_ref()
            .expect("retained heap device")
            .heap;
        unsafe {
            heap.bind_ranges(command, Some(self.ranges[0]), Some(self.ranges[1]));
        }
    }

    pub(super) unsafe fn push_data(&self, command: vk::CommandBuffer, offset: u32, bytes: &[u8]) {
        let heap = &self
            .owner
            .logical
            .native_graphics
            .as_ref()
            .expect("retained heap device")
            .heap;
        unsafe {
            heap.push_data(command, offset, bytes);
        }
    }

    pub(super) fn alloc_cell(
        self: &Arc<Self>,
        descriptor: &HeapDescriptor,
    ) -> Result<ResidentCell, Error> {
        if descriptor.owner != self.owner.owner {
            return Err(Error::Device);
        }
        let sampler = descriptor.kind == vk::DescriptorType::SAMPLER;
        let i = usize::from(sampler);
        self.extend_direct()?;
        let offset = {
            let mut arenas = self.arenas.lock().unwrap_or_else(|p| p.into_inner());
            let arena = &mut arenas[i];
            if let Some(offset) = arena.free.pop() {
                offset
            } else {
                let start = arena
                    .bump
                    .checked_sub(arena.stride)
                    .filter(|start| *start >= arena.floor)
                    .ok_or(Error::Memory)?;
                arena.bump = start;
                u32::try_from(start).map_err(|_| Error::Memory)?
            }
        };
        let buffer = self.buffers[i].as_ref().unwrap();
        if let Err(error) = buffer.upload(
            self.bases[i] + u64::from(offset),
            descriptor.bytes.as_slice(),
        ) {
            self.arenas.lock().unwrap_or_else(|p| p.into_inner())[i]
                .free
                .push(offset);
            return Err(error);
        }
        Ok(ResidentCell {
            heap: self.clone(),
            offset,
            sampler,
        })
    }

    fn ensure_direct(&self, device: &RetainedDevice) -> Result<(), Error> {
        let needs_init = {
            let cached = self.null_bytes.lock().unwrap_or_else(|p| p.into_inner());
            cached[0].is_none() || cached[1].is_none()
        };
        if needs_init {
            let patterns = [
                device
                    .encode_heap_null_sampled_image()?
                    .bytes
                    .as_slice()
                    .to_vec(),
                device.encode_heap_null_sampler()?.bytes.as_slice().to_vec(),
            ];
            let mut cached = self.null_bytes.lock().unwrap_or_else(|p| p.into_inner());
            for (i, pattern) in patterns.into_iter().enumerate() {
                if cached[i].is_none() {
                    cached[i] = Some(pattern.into());
                }
            }
        }
        self.extend_direct()
    }

    fn extend_direct(&self) -> Result<(), Error> {
        for (sampler, slots) in [(false, image_slots()), (true, sampler_slots())] {
            if slots == 0 {
                continue;
            }
            let i = usize::from(sampler);
            let pattern = self.null_bytes.lock().unwrap_or_else(|p| p.into_inner())[i].clone();
            let Some(pattern) = pattern else {
                continue;
            };
            let (from, to) = {
                let mut arenas = self.arenas.lock().unwrap_or_else(|p| p.into_inner());
                let arena = &mut arenas[i];
                let origin = self.direct_origin[i];
                let want = origin
                    .checked_add(
                        u64::from(slots)
                            .checked_mul(arena.stride)
                            .ok_or(Error::Memory)?,
                    )
                    .ok_or(Error::Memory)?;
                if want > arena.bump {
                    return Err(Error::Memory);
                }
                let mut limit = self.direct_limit.lock().unwrap_or_else(|p| p.into_inner());
                if want <= arena.floor {
                    limit[i] = arena.floor;
                    continue;
                }
                let from = arena.floor;
                arena.floor = want;
                limit[i] = want;
                (from, want)
            };
            self.null_fill(i, from, to, &pattern)?;
        }
        Ok(())
    }

    fn null_fill(&self, heap: usize, from: u64, to: u64, pattern: &[u8]) -> Result<(), Error> {
        if pattern.is_empty() || from >= to {
            return Ok(());
        }
        let chunk_bytes = pattern.len() * 4096;
        let mut chunk = Vec::with_capacity(chunk_bytes.min((to - from) as usize));
        while chunk.len() + pattern.len() <= chunk_bytes {
            chunk.extend_from_slice(pattern);
        }
        let buffer = self.buffers[heap].as_ref().unwrap();
        let mut at = from;
        while at < to {
            let n = ((to - at) as usize).min(chunk.len());
            let n = n - n % pattern.len();
            if n == 0 {
                break;
            }
            buffer.upload(self.bases[heap] + at, &chunk[..n])?;
            at += n as u64;
        }
        Ok(())
    }

    fn write_direct_bytes(&self, sampler: bool, index: u32, bytes: &[u8]) -> Result<(), Error> {
        let i = usize::from(sampler);
        let origin = self.direct_origin[i];
        let stride = {
            let arenas = self.arenas.lock().unwrap_or_else(|p| p.into_inner());
            arenas[i].stride
        };
        let byte = origin
            .checked_add(u64::from(index).checked_mul(stride).ok_or(Error::Memory)?)
            .ok_or(Error::Memory)?;
        let mut end = self.direct_limit.lock().unwrap_or_else(|p| p.into_inner())[i];
        if byte + stride > end {
            self.extend_direct()?;
            end = self.direct_limit.lock().unwrap_or_else(|p| p.into_inner())[i];
        }
        if byte + stride > end {
            eprintln!(
                "vk.direct_slot: index={index} byte={byte} stride={stride} limit={end} sampler={sampler}"
            );
            return Err(Error::Memory);
        }
        self.buffers[i]
            .as_ref()
            .unwrap()
            .upload(self.bases[i] + byte, bytes)
    }

    pub fn direct_place(
        &self,
        sampler: bool,
        index: u32,
        descriptor: &HeapDescriptor,
    ) -> Result<(), Error> {
        self.write_direct_bytes(sampler, index, descriptor.bytes.as_slice())
    }

    pub fn direct_clear(&self, sampler: bool, index: u32) -> Result<(), Error> {
        let i = usize::from(sampler);
        let pattern = self.null_bytes.lock().unwrap_or_else(|p| p.into_inner())[i]
            .clone()
            .ok_or(Error::Phase)?;
        self.write_direct_bytes(sampler, index, &pattern)
    }

    pub fn direct_sideband(
        &self,
        device: &RetainedDevice,
        sampler: bool,
        base: u32,
        bytes: u64,
    ) -> Result<u64, Error> {
        let key = (u8::from(sampler), base);
        let mut bands = self.sidebands.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(band) = bands.get(&key)
            && band.size >= bytes
        {
            return Ok(band.address);
        }
        let size = bytes.max(256);
        let allocation = size.checked_add(16).ok_or(Error::Memory)?;
        let buffer = device
            .owner
            .descriptor_heap_buffer(device.physical, allocation)?;
        let raw = buffer.device_address(device.device());
        if raw == 0 {
            device.owner.recycle_buffer(Kind::DescriptorHeap, buffer);
            return Err(Error::Memory);
        }
        let address = align(raw, 16)?;
        let base_offset = address - raw;
        if let Err(error) = zero_upload(&buffer, base_offset, size) {
            device.owner.recycle_buffer(Kind::DescriptorHeap, buffer);
            return Err(error);
        }
        if let Some(previous) = bands.insert(
            key,
            Sideband {
                buffer: Some(buffer),
                address,
                base_offset,
                size,
            },
        ) && let Some(buffer) = previous.buffer
        {
            // The previous address may still be in a root the GPU is reading.
            self.retired_sidebands
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(buffer);
        }
        Ok(address)
    }

    pub fn direct_sideband_write(
        &self,
        device: &RetainedDevice,
        sampler: bool,
        base: u32,
        offset: u64,
        bytes: &[u8],
    ) -> Result<(), Error> {
        let need = offset
            .checked_add(bytes.len() as u64)
            .ok_or(Error::Memory)?;
        self.direct_sideband(device, sampler, base, need)?;
        let bands = self.sidebands.lock().unwrap_or_else(|p| p.into_inner());
        let band = bands.get(&(u8::from(sampler), base)).ok_or(Error::Memory)?;
        band.buffer
            .as_ref()
            .unwrap()
            .upload(band.base_offset + offset, bytes)
    }
}

fn zero_upload(buffer: &Buffer, offset: u64, len: u64) -> Result<(), Error> {
    let chunk = vec![0u8; 1024 * 1024];
    let mut at = 0u64;
    while at < len {
        let n = (len - at).min(chunk.len() as u64) as usize;
        buffer.upload(offset + at, &chunk[..n])?;
        at += n as u64;
    }
    Ok(())
}

impl Drop for ResidentHeap {
    fn drop(&mut self) {
        for buffer in self
            .retired_sidebands
            .get_mut()
            .unwrap_or_else(|p| p.into_inner())
            .drain(..)
        {
            self.owner.recycle_buffer(Kind::DescriptorHeap, buffer);
        }
        for sideband in self
            .sidebands
            .get_mut()
            .unwrap_or_else(|p| p.into_inner())
            .values_mut()
        {
            if let Some(buffer) = sideband.buffer.take() {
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
