// SPDX-License-Identifier: GPL-3.0-or-later
// Derived from Mars7x/echora 16a34a6ecc027faafc7b653a3ab115e437d0ec5a.
// See audio/vendor/echora/NOTICE and LICENSE.
use super::*;
/// A host-visible buffer, persistently mapped.
pub(super) struct Mapped {
    pub(super) buffer: vk::Buffer,
    pub(super) memory: vk::DeviceMemory,
    pub(super) pointer: *mut u8,
    pub(super) size: u64,
    pub(super) coherent: bool,
}

impl Mapped {
    pub(super) const NONE: Self = Self {
        buffer: vk::Buffer::null(),
        memory: vk::DeviceMemory::null(),
        pointer: std::ptr::null_mut(),
        size: 0,
        coherent: true,
    };

    pub(super) fn new(
        video: &VideoDevice,
        size: u64,
        usage: vk::BufferUsageFlags,
        read: bool,
    ) -> Result<Self, String> {
        let buffer = with_profile(|profile| {
            let profiles = [*profile];
            let mut list = vk::VideoProfileListInfoKHR::default().profiles(&profiles);
            let mut info = vk::BufferCreateInfo::default().size(size).usage(usage);
            if usage.contains(vk::BufferUsageFlags::VIDEO_DECODE_SRC_KHR) {
                info = info.push_next(&mut list);
            }
            // SAFETY: valid create info; destroyed by `destroy`.
            unsafe { video.device.create_buffer(&info, None) }
        })
        .map_err(vk_error("vkCreateBuffer (video)"))?;
        let mut mapped = Self {
            buffer,
            ..Self::NONE
        };
        // SAFETY: a live buffer.
        let requirements = unsafe { video.device.get_buffer_memory_requirements(buffer) };
        let visible = vk::MemoryPropertyFlags::HOST_VISIBLE;
        let coherent = vk::MemoryPropertyFlags::HOST_COHERENT;
        let cached = vk::MemoryPropertyFlags::HOST_CACHED;
        let bits = requirements.memory_type_bits;
        // Read-backs want cached memory; uploads want coherent memory.
        let index = if read {
            video
                .memory_type(bits, visible | cached)
                .or_else(|| video.memory_type(bits, visible))
        } else {
            video
                .memory_type(bits, visible | coherent)
                .or_else(|| video.memory_type(bits, visible))
        };
        let Some(index) = index else {
            mapped.destroy(video);
            return Err("no host-visible memory for a video buffer".into());
        };
        mapped.coherent = video.memory.memory_types[index as usize]
            .property_flags
            .contains(coherent);
        let info = vk::MemoryAllocateInfo::default()
            .allocation_size(requirements.size)
            .memory_type_index(index);
        // SAFETY: valid allocate info; the memory is bound, mapped and freed
        // with the buffer.
        let result = unsafe {
            video
                .device
                .allocate_memory(&info, None)
                .and_then(|memory| {
                    mapped.memory = memory;
                    video.device.bind_buffer_memory(buffer, memory, 0)?;
                    video
                        .device
                        .map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())
                })
        };
        match result {
            Ok(pointer) => {
                mapped.pointer = pointer.cast();
                mapped.size = size;
                Ok(mapped)
            }
            Err(error) => {
                mapped.destroy(video);
                Err(format!("video buffer memory: {error}"))
            }
        }
    }

    pub(super) fn destroy(&mut self, video: &VideoDevice) {
        // SAFETY: no GPU work using the buffer is pending (decoding waits
        // for every submission); freeing memory unmaps it.
        unsafe {
            if self.buffer != vk::Buffer::null() {
                video.device.destroy_buffer(self.buffer, None);
            }
            if self.memory != vk::DeviceMemory::null() {
                video.device.free_memory(self.memory, None);
            }
        }
        *self = Self::NONE;
    }
}
