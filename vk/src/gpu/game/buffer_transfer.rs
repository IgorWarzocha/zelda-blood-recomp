//! Queue-ordered resident buffer operations. No canonical CPU intermediate.
use super::{GameRenderer, graphics::command::memory_barrier};
use crate::Error;
use ash::vk;

// Transfers only publish transfer writes. Do not pull unrelated shader/host
// writes into a second ALL_COMMANDS source dependency after every copy/fill.
// Keep this memory-scoped (not buffer-scoped) for physical backing aliases.
fn transfer_write_barrier(device: &ash::Device, command: vk::CommandBuffer) {
    let barrier = vk::MemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::TRANSFER)
        .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS | vk::PipelineStageFlags2::HOST)
        .dst_access_mask(
            vk::AccessFlags2::MEMORY_READ
                | vk::AccessFlags2::MEMORY_WRITE
                | vk::AccessFlags2::HOST_READ,
        );
    unsafe {
        device.cmd_pipeline_barrier2(
            command,
            &vk::DependencyInfo::default().memory_barriers(&[barrier]),
        )
    };
}

impl GameRenderer {
    fn transfer_buffer(&self, id: u64, offset: u64, size: u64) -> Result<vk::Buffer, Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let buffer = self.buffers.get(&id).ok_or(Error::Missing)?;
        offset
            .checked_add(size)
            .filter(|&end| end <= buffer.size)
            .ok_or(Error::Memory)?;
        Ok(buffer.buffer)
    }

    /// Byte-exact copy, including unaligned offsets and allocation tails.
    /// Overlapping self copies use a device-local immutable intermediate.
    pub fn copy_buffer(
        &mut self,
        src: u64,
        src_offset: u64,
        dst: u64,
        dst_offset: u64,
        size: u64,
    ) -> Result<(), Error> {
        let source = self.transfer_buffer(src, src_offset, size)?;
        let target = self.transfer_buffer(dst, dst_offset, size)?;
        if size == 0 {
            return Ok(());
        }
        let overlap =
            source == target && src_offset < dst_offset + size && dst_offset < src_offset + size;
        let scratch = if overlap {
            Some(super::super::buffer::Buffer::device_local(
                &self.logical.device,
                &self.adapter.memory,
                size,
                vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST,
            )?)
        } else {
            None
        };
        let result = (|| {
            let command = self.begin_graphics()?;
            // Declare both ranges before recording: all initial CPU inputs
            // join the universal pre-body upload, not an in-body host write.
            self.note_buffer_ranges([(src, src_offset, size), (dst, dst_offset, size)])?;
            memory_barrier(&self.logical.device, command);
            unsafe {
                if let Some(scratch) = &scratch {
                    self.logical.device.cmd_copy_buffer(
                        command,
                        source,
                        scratch.buffer,
                        &[vk::BufferCopy::default().src_offset(src_offset).size(size)],
                    );
                    transfer_write_barrier(&self.logical.device, command);
                    self.logical.device.cmd_copy_buffer(
                        command,
                        scratch.buffer,
                        target,
                        &[vk::BufferCopy::default().dst_offset(dst_offset).size(size)],
                    );
                } else {
                    self.logical.device.cmd_copy_buffer(
                        command,
                        source,
                        target,
                        &[vk::BufferCopy::default()
                            .src_offset(src_offset)
                            .dst_offset(dst_offset)
                            .size(size)],
                    );
                }
            }
            transfer_write_barrier(&self.logical.device, command);
            self.finish_graphics()
        })();
        if let Some(scratch) = scratch {
            self.defer_release(move |device| scratch.destroy(device));
        }
        result
    }

    /// Ordered CPU-captured uniform/update bytes. Upload staging is immutable
    /// until the recording's actual physical completion.
    pub fn update_buffer(&mut self, id: u64, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        self.upload(id, offset, bytes)
    }

    /// Maxwell buffer clears are word fills. Misaligned byte clears must not
    /// silently become a different Vulkan operation.
    pub fn fill_buffer(&mut self, id: u64, offset: u64, size: u64, value: u32) -> Result<(), Error> {
        let target = self.transfer_buffer(id, offset, size)?;
        if offset % 4 != 0 || size % 4 != 0 {
            return Err(Error::Unsupported);
        }
        if size == 0 {
            return Ok(());
        }
        let command = self.begin_graphics()?;
        self.note_buffer_ranges([(id, offset, size)])?;
        memory_barrier(&self.logical.device, command);
        unsafe { self.logical.device.cmd_fill_buffer(command, target, offset, size, value) };
        transfer_write_barrier(&self.logical.device, command);
        self.finish_graphics()
    }
}
