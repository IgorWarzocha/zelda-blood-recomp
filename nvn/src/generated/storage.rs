//! Exclusive argument/preprocess storage owned by the retained native tape lease.
use crate::{
    Error,
    allocation::{Memory, Request, allocate},
    context::Context,
};
use ash::vk;
use std::{ops::Range, sync::Arc};

pub(crate) struct Storage {
    pub handle: vk::Buffer,
    pub address: u64,
    pub size: u64,
    memory: Memory,
    device: native_vk::graphics::RetainedDevice,
}

/// Borrowed cursor into one exclusive record; it retains no operand or buffer.
pub(super) struct Record<'a> {
    storage: &'a mut Storage,
    previous: &'a mut Vec<u8>,
    remaining: Range<usize>,
    written: usize,
}

impl Record<'_> {
    pub fn write(&mut self, bytes: &[u8]) -> Result<usize, Error> {
        let start = self.remaining.start;
        let end = start
            .checked_add(bytes.len())
            .filter(|&end| end <= self.remaining.end)
            .ok_or(Error::Invalid("generated record stride"))?;
        let changed = end > self.previous.len() || self.previous[start..end] != *bytes;
        if changed {
            self.storage.write_private(start, bytes)?;
            self.previous.resize(self.previous.len().max(end), 0);
            self.previous[start..end].copy_from_slice(bytes);
            self.written += bytes.len();
        }
        self.remaining.start = end;
        Ok(if changed { bytes.len() } else { 0 })
    }
}
impl Storage {
    pub(crate) fn leased_bytes(&self) -> u64 {
        self.memory.bytes
    }

    pub(crate) fn new(ctx: &Arc<Context>, size: u64) -> Result<Self, Error> {
        let mut usage = vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS
            | vk::BufferUsageFlags::INDIRECT_BUFFER
            | vk::BufferUsageFlags::STORAGE_BUFFER
            | vk::BufferUsageFlags::UNIFORM_BUFFER;
        if ctx.caps.conditional_rendering {
            usage |= vk::BufferUsageFlags::TRANSFER_DST
                | vk::BufferUsageFlags::CONDITIONAL_RENDERING_EXT;
        }
        let info = vk::BufferCreateInfo::default()
            .size(size)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let handle = unsafe { ctx.vk.create_buffer(&info, None) }?;
        let allocate_storage = || {
            let request = Request::buffer(ctx, handle);
            let coherent =
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
            let local = coherent | vk::MemoryPropertyFlags::DEVICE_LOCAL;
            let available = (0..ctx.heaps.memory_type_count).any(|i| {
                request.requirements.memory_type_bits & (1 << i) != 0
                    && ctx.heaps.memory_types[i as usize]
                        .property_flags
                        .contains(local)
            });
            let required = if available { local } else { coherent };
            allocate(ctx, request, required, std::panic::Location::caller())
        };
        match allocate_storage() {
            Ok(memory) => Ok(Self::bound(ctx, handle, size, memory)),
            Err(error) => {
                unsafe { ctx.vk.destroy_buffer(handle, None) };
                Err(error)
            }
        }
    }

    pub(super) fn new_preprocess(
        ctx: &Context,
        requirements: vk::MemoryRequirements,
    ) -> Result<Self, Error> {
        // ash 0.38 does not name VK_BUFFER_USAGE_2_PREPROCESS_BUFFER_BIT_EXT.
        const PREPROCESS_BUFFER_EXT: u64 = 0x8000_0000;
        let mut flags = vk::BufferUsageFlags2CreateInfoKHR::default().usage(
            vk::BufferUsageFlags2KHR::SHADER_DEVICE_ADDRESS
                | vk::BufferUsageFlags2KHR::from_raw(PREPROCESS_BUFFER_EXT),
        );
        let info = vk::BufferCreateInfo::default()
            .size(requirements.size)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .push_next(&mut flags);
        ctx.preflight_buffer_create(&info)?;
        // The tape grouped nonzero requirements by type mask and kept the
        // largest alignment. VMA intersects that mask with the actual buffer.
        let (handle, lease) = unsafe {
            ctx.renderer.allocator().create_aligned_buffer(
                &info,
                native_vk::GpuRequest {
                    required: vk::MemoryPropertyFlags::DEVICE_LOCAL,
                    preferred: vk::MemoryPropertyFlags::empty(),
                    memory_type_bits: requirements.memory_type_bits,
                    dedicated: false,
                    map: false,
                },
                requirements.alignment,
            )
        }?;
        let storage = Self::bound(
            ctx,
            handle,
            requirements.size,
            Memory::from_gpu(ctx, lease, std::panic::Location::caller()),
        );
        if storage.address == 0 || storage.address % requirements.alignment != 0 {
            return Err(Error::Invalid("generated preprocess address alignment"));
        }
        Ok(storage)
    }

    fn bound(ctx: &Context, handle: vk::Buffer, size: u64, memory: Memory) -> Self {
        Self {
            handle,
            address: unsafe {
                ctx.vk.get_buffer_device_address(
                    &vk::BufferDeviceAddressInfo::default().buffer(handle),
                )
            },
            size,
            memory,
            device: ctx.renderer.clone(),
        }
    }
    /// The caller owns a disjoint range in an unissued or retired arena.
    pub(super) fn write_private(&mut self, offset: usize, data: &[u8]) -> Result<(), Error> {
        if offset
            .checked_add(data.len())
            .is_none_or(|end| end as u64 > self.size)
        {
            return Err(Error::Invalid("generated private data bounds"));
        }
        let mapped = self.memory.mapped()?;
        unsafe {
            std::ptr::copy_nonoverlapping(data.as_ptr(), mapped.as_ptr().add(offset), data.len());
        }
        Ok(())
    }

    /// Publish an exact admitted word patch into an exclusive table. The words
    /// themselves are its only host shadow; no byte repack or second copy is needed.
    pub(crate) fn write_words(&mut self, first: usize, words: &[u64]) -> Result<(), Error> {
        let offset = first
            .checked_mul(8)
            .ok_or(Error::Invalid("generated table word offset"))?;
        // Every u64 is fully initialized, has no padding, and was previously
        // serialized using to_ne_bytes. Borrowing its bytes preserves that ABI.
        let bytes = unsafe {
            std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), std::mem::size_of_val(words))
        };
        self.write_private(offset, bytes)
    }
    pub(super) fn publish(
        &mut self,
        previous: &mut Vec<u8>,
        range: Range<usize>,
        write: impl FnOnce(&mut Record<'_>) -> Result<(), Error>,
    ) -> Result<usize, Error> {
        if range.is_empty() || range.end as u64 > self.size {
            return Err(Error::Invalid("generated argument storage bounds"));
        }
        if previous.is_empty() {
            previous.reserve_exact(self.size as usize);
        }
        let mut record = Record {
            storage: self,
            previous,
            remaining: range,
            written: 0,
        };
        write(&mut record)?;
        if !record.remaining.is_empty() {
            return Err(Error::Invalid("generated record stride"));
        }
        Ok(record.written)
    }
}
impl Drop for Storage {
    fn drop(&mut self) {
        unsafe { self.device.device().destroy_buffer(self.handle, None) };
    }
}
