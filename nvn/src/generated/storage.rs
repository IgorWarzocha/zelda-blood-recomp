//! Exclusive argument/preprocess storage, recycled only after its consuming Run returns.
use crate::{
    Error,
    allocation::{Memory, Request, allocate},
    context::Context,
};
use ash::vk;
use std::{ops::Range, sync::Arc};

/// Count bytes 0..4 belong to the CPU. Predicate bytes 4..8 belong to the
/// ordered GPU copy. Records begin at 16 and never overwrite either word.
pub(crate) const RECORD_OFFSET: usize = 16;
pub(crate) const PREDICATE_OFFSET: u64 = 4;

pub(crate) struct Storage {
    pub handle: vk::Buffer,
    pub address: u64,
    pub size: u64,
    memory: Memory,
    device: native_vk::graphics::RetainedDevice,
}
impl Storage {
    pub(crate) fn leased_bytes(&self) -> u64 {
        self.memory.bytes
    }

    pub(crate) fn new(
        ctx: &Arc<Context>,
        size: u64,
        preprocess: Option<vk::MemoryRequirements>,
    ) -> Result<Self, Error> {
        let usage = u64::from(vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS.as_raw())
            | if preprocess.is_some() {
                0x8000_0000
            } else {
                let mut usage = vk::BufferUsageFlags::INDIRECT_BUFFER
                    | vk::BufferUsageFlags::STORAGE_BUFFER
                    | vk::BufferUsageFlags::UNIFORM_BUFFER;
                if ctx.caps.conditional_rendering {
                    usage |= vk::BufferUsageFlags::TRANSFER_DST
                        | vk::BufferUsageFlags::CONDITIONAL_RENDERING_EXT;
                }
                u64::from(usage.as_raw())
            };
        let mut flags = vk::BufferUsageFlags2CreateInfoKHR::default()
            .usage(vk::BufferUsageFlags2KHR::from_raw(usage));
        let info = vk::BufferCreateInfo::default()
            .size(size)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .push_next(&mut flags);
        let handle = unsafe { ctx.vk.create_buffer(&info, None) }?;
        let allocate_storage = || {
            let mut request = Request::buffer(ctx, handle);
            if let Some(required) = preprocess {
                request.requirements.alignment =
                    request.requirements.alignment.max(required.alignment);
                request.requirements.memory_type_bits &= required.memory_type_bits;
            }
            let coherent =
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
            let required = if preprocess.is_some() {
                vk::MemoryPropertyFlags::DEVICE_LOCAL
            } else {
                let local = coherent | vk::MemoryPropertyFlags::DEVICE_LOCAL;
                let available = (0..ctx.heaps.memory_type_count).any(|i| {
                    request.requirements.memory_type_bits & (1 << i) != 0
                        && ctx.heaps.memory_types[i as usize]
                            .property_flags
                            .contains(local)
                });
                if available { local } else { coherent }
            };
            let memory = allocate(ctx, request, required, std::panic::Location::caller())?;
            unsafe { ctx.vk.bind_buffer_memory(handle, memory.raw, memory.offset) }?;
            let address = unsafe {
                ctx.vk.get_buffer_device_address(
                    &vk::BufferDeviceAddressInfo::default().buffer(handle),
                )
            };
            Ok((memory, address))
        };
        match allocate_storage() {
            Ok((memory, address)) => {
                let storage = Self {
                    handle,
                    address,
                    size,
                    memory,
                    device: ctx.renderer.clone(),
                };
                if let Some(required) = preprocess
                    && (required.alignment == 0 || address % required.alignment != 0)
                {
                    return Err(Error::Invalid("generated preprocess address alignment"));
                }
                Ok(storage)
            }
            Err(error) => {
                unsafe { ctx.vk.destroy_buffer(handle, None) };
                Err(error)
            }
        }
    }
    pub(crate) fn write_count(&mut self, count: u32) -> Result<(), Error> {
        if self.size < RECORD_OFFSET as u64 {
            return Err(Error::Invalid("generated count storage bounds"));
        }
        let mapped = self.memory.mapped()?;
        unsafe { mapped.as_ptr().cast::<u32>().write_unaligned(count) };
        Ok(())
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
            .and_then(|offset| offset.checked_add(RECORD_OFFSET))
            .ok_or(Error::Invalid("generated table word offset"))?;
        // Every u64 is fully initialized, has no padding, and was previously
        // serialized using to_ne_bytes. Borrowing its bytes preserves that ABI.
        let bytes = unsafe {
            std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), std::mem::size_of_val(words))
        };
        self.write_private(offset, bytes)
    }
    pub(crate) fn write_changed(
        &mut self,
        bytes: &[u8],
        stride: usize,
        previous: &mut Vec<u8>,
    ) -> Result<usize, Error> {
        if bytes
            .len()
            .checked_add(RECORD_OFFSET)
            .is_none_or(|end| end as u64 > self.size)
            || stride == 0
            || bytes.len() % stride != 0
        {
            return Err(Error::Invalid("generated argument storage bounds"));
        }
        let prior_len = previous.len();
        if previous.len() < bytes.len() {
            previous.resize(bytes.len(), 0);
        }
        let mapped = self.memory.mapped()?;
        let mut written = 0;
        for (index, record) in bytes.chunks_exact(stride).enumerate() {
            let start = index * stride;
            let end = start + stride;
            if end <= prior_len && previous[start..end] == *record {
                continue;
            }
            unsafe {
                std::ptr::copy_nonoverlapping(
                    record.as_ptr(),
                    mapped.as_ptr().add(RECORD_OFFSET + start),
                    stride,
                );
            }
            previous[start..end].copy_from_slice(record);
            written += stride;
        }
        Ok(written)
    }

    /// The tape builder owns the exact disjoint argument ranges. No GPU
    /// command writes those ranges; compare in host memory, not mapped VRAM.
    pub(super) fn publish_rows(
        &mut self,
        previous: &mut Vec<u8>,
        ranges: impl Iterator<Item = Range<usize>>,
        mut pack: impl FnMut(usize, &mut Vec<u8>) -> Result<(), Error>,
        mut observe: impl FnMut(usize, bool, &[u8], &[u8]),
    ) -> Result<u64, Error> {
        let first = previous.is_empty();
        let mut next = Vec::new();
        let mapped = self.memory.mapped()?;
        previous.resize(self.size as usize, 0);
        let mut written = 0;
        for (index, range) in ranges.enumerate() {
            next.clear();
            pack(index, &mut next)?;
            if next.len() != range.len() || range.end as u64 > self.size {
                return Err(Error::Invalid("retained tape action stride"));
            }
            let old = &mut previous[range.clone()];
            let changed = first || *old != next[..];
            observe(index, changed, old, &next);
            if !changed {
                continue;
            }
            unsafe {
                std::ptr::copy_nonoverlapping(
                    next.as_ptr(),
                    mapped.as_ptr().add(range.start),
                    next.len(),
                );
            }
            old.copy_from_slice(&next);
            written += next.len() as u64;
        }
        Ok(written)
    }
}
impl Drop for Storage {
    fn drop(&mut self) {
        unsafe { self.device.device().destroy_buffer(self.handle, None) };
    }
}
