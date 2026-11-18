//! Ordered packed copies retain real resource, alias and publication boundaries.
use super::*;
use std::collections::HashMap;
mod statistics;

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
        if let [piece] = pieces {
            return self.copy_packed_piece(packed, *piece, to_packed);
        }
        let mut groups: Vec<(vk::Buffer, Vec<vk::BufferCopy>)> = Vec::new();
        let mut reads = Vec::with_capacity(pieces.len());
        let mut overwrites: Vec<(u64, Vec<(u64, u64)>)> = Vec::new();
        // Scatter destinations may physically alias through distinct imported
        // wrappers. Keep their original order with a dependency in that case.
        let mut ordered = false;
        let mut destinations: HashMap<vk::Buffer, Vec<(u64, u64)>> = HashMap::new();
        let mut imported_owner = None;
        let mut packed_end = 0;
        for &(id, offset, at, size) in pieces {
            let owner = self.transfer_buffer(id, offset, size, !to_packed)?;
            let storage = self.transfer_buffer(packed, at, size, to_packed)?;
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
            if overwrites
                .last()
                .is_none_or(|(owner, _)| *owner != destination.0)
            {
                overwrites.push((destination.0, Vec::new()));
            }
            overwrites
                .last_mut()
                .unwrap()
                .1
                .push((destination.1, destination.2));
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
        for (id, ranges) in &overwrites {
            for &(offset, size) in ranges {
                self.ensure_buffer_resident(*id, offset, size)?;
                self.note_buffer_uses([*id]);
            }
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
        for (id, ranges) in overwrites {
            if let Some(source) = self.buffer_publications.get(&id) {
                source.overwrite_ranges(&ranges)?;
            }
        }
        statistics::record(pieces, to_packed);
        Ok(())
    }

    /// A single copy has no scatter ordering or owner grouping to discover.
    /// Preserve the same live resource, hazard and completed-copy callbacks.
    fn copy_packed_piece(
        &mut self,
        packed: u64,
        (id, offset, at, size): (u64, u64, u64, u64),
        to_packed: bool,
    ) -> Result<(), Error> {
        let owner = self.transfer_buffer(id, offset, size, !to_packed)?;
        let storage = self.transfer_buffer(packed, at, size, to_packed)?;
        if owner == storage {
            return Err(Error::Unsupported);
        }
        if size == 0 {
            return Ok(());
        }
        let (source, destination, src, dst) = if to_packed {
            ((id, offset, size), (packed, at, size), owner, storage)
        } else {
            ((packed, at, size), (id, offset, size), storage, owner)
        };
        let command = self.transfer_recording_command()?;
        self.note_buffer_ranges([source])?;
        self.ensure_buffer_resident(destination.0, destination.1, destination.2)?;
        self.note_buffer_uses([destination.0]);
        self.order_accesses(
            command,
            vec![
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
            ],
        );
        let region = vk::BufferCopy::default()
            .src_offset(source.1)
            .dst_offset(destination.1)
            .size(size);
        unsafe {
            self.logical
                .device
                .cmd_copy_buffer(command, src, dst, &[region]);
        }
        self.finish_graphics()?;
        if let Some(publication) = self.buffer_publications.get(&destination.0) {
            publication.overwrite_ranges(&[(destination.1, destination.2)])?;
        }
        statistics::record(&[(id, offset, at, size)], to_packed);
        Ok(())
    }
}
