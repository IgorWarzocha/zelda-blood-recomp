//! Queue-ordered resident buffer operations. No canonical CPU intermediate.
use super::buffer_pool::Kind;
use super::{GameRenderer, dependencies::Access};
use crate::Error;
use ash::vk;
use std::collections::HashMap;

// Scatter order is internal to one merged ledger operation. Keep this
// memory-scoped for imported aliases, but do not stall unrelated shader stages.
fn transfer_write_barrier(device: &ash::Device, command: vk::CommandBuffer) {
    let barrier = vk::MemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::TRANSFER)
        .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::TRANSFER)
        .dst_access_mask(vk::AccessFlags2::TRANSFER_READ | vk::AccessFlags2::TRANSFER_WRITE);
    unsafe {
        device.cmd_pipeline_barrier2(
            command,
            &vk::DependencyInfo::default().memory_barriers(&[barrier]),
        )
    };
}

impl GameRenderer {
    /// Gather/scatter an immutable packed snapshot. `packed` must be a private,
    /// non-imported allocation distinct from every guest owner. Adjacent pieces
    /// for one owner share a Vulkan call and the batch shares its dependencies.
    /// Packed offsets must be ascending and nonoverlapping.
    pub fn copy_buffer_pack(
        &mut self,
        packed: u64,
        pieces: &[(u64, u64, u64, u64)],
        to_packed: bool,
    ) -> Result<(), Error> {
        let scratch = self.buffers.get(&packed).ok_or(Error::Missing)?;
        if scratch.is_imported() {
            return Err(Error::Unsupported);
        }
        let mut groups: Vec<(vk::Buffer, Vec<vk::BufferCopy>)> = Vec::new();
        let mut reads = Vec::with_capacity(pieces.len());
        let mut overwrites = Vec::with_capacity(pieces.len());
        // Scatter destinations may physically alias through distinct imported
        // wrappers. Keep their original order with a dependency in that case.
        let mut ordered = false;
        let mut destinations: HashMap<vk::Buffer, Vec<(u64, u64)>> = HashMap::new();
        let mut imported_owner = None;
        let mut packed_end = 0;
        for &(id, offset, at, size) in pieces {
            let owner = self.transfer_buffer(id, offset, size)?;
            let storage = self.transfer_buffer(packed, at, size)?;
            if owner == storage {
                return Err(Error::Unsupported);
            }
            if size == 0 {
                continue;
            }
            if at < packed_end {
                return Err(Error::Memory);
            }
            packed_end = at + size;
            if !to_packed {
                if self.buffers[&id].is_imported() {
                    ordered |= *imported_owner.get_or_insert(owner) != owner;
                }
                destinations
                    .entry(owner)
                    .or_default()
                    .push((offset, offset + size));
            }
            let (source, destination) = if to_packed {
                ((id, offset, size), (packed, at, size))
            } else {
                ((packed, at, size), (id, offset, size))
            };
            reads.push(source);
            overwrites.push(destination);
            let region = vk::BufferCopy::default()
                .src_offset(if to_packed { offset } else { at })
                .dst_offset(if to_packed { at } else { offset })
                .size(size);
            if groups.last().is_none_or(|group| group.0 != owner) {
                groups.push((owner, Vec::new()));
            }
            groups.last_mut().unwrap().1.push(region);
        }
        if groups.is_empty() {
            return Ok(());
        }
        for ranges in destinations.values_mut() {
            ranges.sort_unstable();
            ordered |= ranges.windows(2).any(|pair| pair[1].0 < pair[0].1);
        }
        if ordered {
            static REPORTED: std::sync::Once = std::sync::Once::new();
            REPORTED.call_once(|| eprintln!("vk: packed scatter uses ordered per-piece dependencies for overlapping or potentially aliased imported destinations"));
        }
        let storage = self.buffers[&packed].buffer;
        let command = self.transfer_recording_command()?;
        self.note_buffer_ranges(reads)?;
        // Admit and retain every destination before recording, without
        // declaring its old bytes as input. Copy coverage is reported below.
        for &(id, offset, size) in &overwrites {
            self.ensure_buffer_resident(id, offset, size)?;
            self.note_buffer_uses([id]);
        }
        let accesses = pieces
            .iter()
            .filter(|piece| piece.3 != 0)
            .flat_map(|&(id, offset, at, size)| {
                [
                    self.buffer_range_access(
                        packed,
                        at,
                        size,
                        vk::PipelineStageFlags2::COPY,
                        to_packed,
                    ),
                    self.buffer_range_access(
                        id,
                        offset,
                        size,
                        vk::PipelineStageFlags2::COPY,
                        !to_packed,
                    ),
                ]
            })
            .collect();
        self.order_accesses(command, accesses);
        for (owner, regions) in groups {
            let (src, dst) = if to_packed {
                (owner, storage)
            } else {
                (storage, owner)
            };
            if ordered {
                // Snapshot is immutable; overlapping destinations retain the
                // guest row order rather than invoking undefined multi-region copies.
                for region in regions {
                    unsafe {
                        self.logical
                            .device
                            .cmd_copy_buffer(command, src, dst, &[region])
                    };
                    transfer_write_barrier(&self.logical.device, command);
                }
            } else {
                unsafe {
                    self.logical
                        .device
                        .cmd_copy_buffer(command, src, dst, &regions)
                };
            }
        }
        self.finish_graphics()?;
        // Only successful recording establishes an overwrite. Keep the real
        // ordered scatter and source dependencies above, including aliases.
        for (id, offset, size) in overwrites {
            if let Some(source) = self.buffer_publications.get(&id) {
                source.overwrite(offset, size)?;
            }
        }
        Ok(())
    }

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
        let target = self.transfer_buffer(id, offset, size)?;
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
