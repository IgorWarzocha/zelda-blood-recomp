//! Queue-ordered resident buffer operations. No canonical CPU intermediate.
use super::buffer_pool::Kind;
use super::{GameRenderer, dependencies::Access};
use crate::Error;
use ash::vk;
mod packed;

impl GameRenderer {
    /// Physical requirement bytes for a dedicated native buffer allocation.
    /// Imported, sparse and shared snapshot owners have separate accounting.
    pub fn buffer_allocation_bytes(&self, id: u64) -> Result<u64, Error> {
        let buffer = self.buffers.get(&id).ok_or(Error::Missing)?;
        if buffer.is_imported()
            || buffer.is_sparse()
            || buffer.is_snapshot()
            || buffer.is_cached_copy_source()
        {
            return Err(Error::Unsupported);
        }
        Ok(buffer.allocation_size)
    }

    fn transfer_buffer(
        &self,
        id: u64,
        offset: u64,
        size: u64,
        write: bool,
    ) -> Result<vk::Buffer, Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let buffer = self.buffers.get(&id).ok_or(Error::Missing)?;
        if write && buffer.is_cached_copy_source() {
            return Err(Error::Unsupported);
        }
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
        let source = self.transfer_buffer(src, src_offset, size, false)?;
        let target = self.transfer_buffer(dst, dst_offset, size, true)?;
        if size == 0 {
            return Ok(());
        }
        let overlap =
            source == target && src_offset < dst_offset + size && dst_offset < src_offset + size;
        let scratch = if overlap {
            Some(self.pooled_buffer(Kind::Transfer, size)?)
        } else {
            None
        };
        let result = (|| {
            let command = self.transfer_recording_command()?;
            // Declare both ranges before recording: all initial CPU inputs
            // join the universal pre-body upload, not an in-body host write.
            self.note_buffer_ranges([(src, src_offset, size), (dst, dst_offset, size)])?;
            let first_destination = scratch.as_ref().map_or_else(
                || {
                    self.buffer_range_access(
                        dst,
                        dst_offset,
                        size,
                        vk::PipelineStageFlags2::COPY,
                        true,
                    )
                },
                |scratch| {
                    Access::private_buffer_range(
                        scratch.buffer,
                        0,
                        size,
                        vk::PipelineStageFlags2::COPY,
                        true,
                    )
                },
            );
            self.order_accesses(
                command,
                vec![
                    self.buffer_range_access(
                        src,
                        src_offset,
                        size,
                        vk::PipelineStageFlags2::COPY,
                        false,
                    ),
                    first_destination,
                ],
            );
            unsafe {
                if let Some(scratch) = &scratch {
                    self.logical.device.cmd_copy_buffer(
                        command,
                        source,
                        scratch.buffer,
                        &[vk::BufferCopy::default().src_offset(src_offset).size(size)],
                    );
                    self.order_accesses(
                        command,
                        vec![
                            Access::private_buffer_range(
                                scratch.buffer,
                                0,
                                size,
                                vk::PipelineStageFlags2::COPY,
                                false,
                            ),
                            self.buffer_range_access(
                                dst,
                                dst_offset,
                                size,
                                vk::PipelineStageFlags2::COPY,
                                true,
                            ),
                        ],
                    );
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
            self.finish_graphics()
        })();
        if let Some(scratch) = scratch {
            // No operation can consume this private intermediate again. Its
            // allocation cannot be recycled until this recording completes.
            self.dependencies
                .forget(super::dependencies::Resource::Buffer(scratch.buffer));
            self.defer_buffer_recycle(Kind::Transfer, scratch);
        }
        result
    }

    /// Ordered CPU-captured uniform/update bytes. Upload staging is immutable
    /// until the recording's actual physical completion.
    pub fn update_buffer(&mut self, id: u64, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let buffer = self.buffers.get(&id).ok_or(Error::Missing)?;
        // Launch dimensions patch a freshly captured, private C0 snapshot
        // before its first descriptor use. Do not turn that 12-byte patch
        // into a transfer and two queue-wide barriers. A later ordered update
        // of a live snapshot must still retain immutable staging: prior draws
        // may not observe bytes from a future command.
        if buffer.is_snapshot() && !self.buffer_in_flight(id) {
            buffer.upload(&self.logical.device, offset, bytes)?;
            static PATCHES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = PATCHES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            if n.is_power_of_two() {
                eprintln!("vk.snapshot pre_use_patches={n} path=direct-completion-owned");
            }
            return Ok(());
        }
        self.upload(id, offset, bytes)
    }

    /// Maxwell buffer clears are word fills. Misaligned byte clears must not
    /// silently become a different Vulkan operation.
    pub fn fill_buffer(
        &mut self,
        id: u64,
        offset: u64,
        size: u64,
        value: u32,
    ) -> Result<(), Error> {
        let target = self.transfer_buffer(id, offset, size, true)?;
        if offset % 4 != 0 || size % 4 != 0 {
            return Err(Error::Unsupported);
        }
        if size == 0 {
            return Ok(());
        }
        let command = self.transfer_recording_command()?;
        self.note_buffer_ranges([(id, offset, size)])?;
        self.order_accesses(
            command,
            vec![self.buffer_range_access(id, offset, size, vk::PipelineStageFlags2::CLEAR, true)],
        );
        unsafe {
            self.logical
                .device
                .cmd_fill_buffer(command, target, offset, size, value)
        };
        self.finish_graphics()
    }
}
