//! Per-operation immutable sources share staging pages and a prefix copy phase.
use super::*;

const PAGE_BYTES: u64 = 64 * 1024;
const PENDING_BYTES: u64 = 4 * 1024 * 1024;

struct Page {
    storage: Arc<Storage>,
    buffer: vk::Buffer,
    capacity: u64,
    used: u64,
    copies: Vec<(vk::Buffer, vk::BufferCopy)>,
}

#[derive(Default)]
pub(in crate::gpu::game) struct DeferredReadbacks {
    pages: Vec<Page>,
    bytes: u64,
    source: vk::PipelineStageFlags2,
    destination: vk::PipelineStageFlags2,
}

impl GameRenderer {
    /// Reserve a distinct verdict ticket without breaking the current draw scope.
    /// Every source range MUST be private and receive no further CPU/GPU writes
    /// after its producing operation. Unique fault arenas satisfy this contract;
    /// reused headers and mutable diagnostic inputs require immediate snapshots.
    /// The owning recording leases source objects through its suffix copies and
    /// physical completion, even when the caller destroys their public IDs.
    pub fn record_immutable_buffer_readbacks(
        &mut self,
        requests: &[BufferReadback],
    ) -> Result<RecordedBufferReadback, Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let mut total = 0u64;
        let mut copies = Vec::with_capacity(requests.len());
        for request in requests {
            let source = self.buffers.get(&request.buffer).ok_or(Error::Missing)?;
            if source.is_imported()
                || request.size == 0
                || request
                    .offset
                    .checked_add(request.size)
                    .is_none_or(|end| end > source.size)
            {
                return Err(Error::Memory);
            }
            total = total.checked_add(3).ok_or(Error::Memory)? & !3;
            copies.push((
                source.buffer,
                vk::BufferCopy::default()
                    .src_offset(request.offset)
                    .dst_offset(total)
                    .size(request.size),
            ));
            total = total.checked_add(request.size).ok_or(Error::Memory)?;
        }
        if total == 0 || total > PENDING_BYTES {
            return Err(Error::Memory);
        }
        // This API requires an actual producer in the current recording. It
        // cannot attach a future copy to a prefix that was already submitted.
        self.recorded().ok_or(Error::Phase)?;
        if self
            .submissions
            .recording
            .as_ref()
            .ok_or(Error::Phase)?
            .readbacks
            .bytes
            + total
            > PENDING_BYTES
        {
            self.flush_deferred_readbacks()?;
        }
        self.note_buffer_ranges(requests.iter().map(|r| (r.buffer, r.offset, r.size)))?;
        let recorded = self.recorded().ok_or(Error::Phase)?;
        let fits = self
            .submissions
            .recording
            .as_ref()
            .ok_or(Error::Phase)?
            .readbacks
            .pages
            .last()
            .is_some_and(|p| {
                let aligned = (p.used + 3) & !3;
                p.capacity
                    .checked_sub(aligned)
                    .is_some_and(|available| total <= available)
            });
        if !fits {
            let buffer = self.pooled_buffer(Kind::Readback, total.max(PAGE_BYTES))?;
            let handle = buffer.buffer;
            let capacity = buffer.size;
            let storage = Arc::new(Storage {
                buffer: Mutex::new(Some(buffer)),
                lifetime: self.lifetime.clone(),
            });
            let retained = storage.clone();
            self.defer_release(move |_| drop(retained));
            self.submissions
                .recording
                .as_mut()
                .ok_or(Error::Phase)?
                .readbacks
                .pages
                .push(Page {
                    storage,
                    buffer: handle,
                    capacity,
                    used: 0,
                    copies: Vec::new(),
                });
        }
        // Declare the logical copy at the producer boundary but defer its
        // physical commands. Immutability forbids intervening source writers.
        // Save the real producer stages now: destroying a transient ID can
        // remove its ledger entry before the suffix is physically recorded.
        let accesses = requests
            .iter()
            .map(|r| {
                self.buffer_range_access(
                    r.buffer,
                    r.offset,
                    r.size,
                    vk::PipelineStageFlags2::COPY,
                    false,
                )
            })
            .collect();
        let barriers = self.dependencies.record(accesses, &[]);
        let pending = &mut self
            .submissions
            .recording
            .as_mut()
            .ok_or(Error::Phase)?
            .readbacks;
        for barrier in barriers {
            pending.source |= barrier.src_stage_mask;
            pending.destination |= barrier.dst_stage_mask;
        }
        let page = pending.pages.last_mut().ok_or(Error::Phase)?;
        let offset = (page.used + 3) & !3;
        let mut ranges = Vec::with_capacity(copies.len());
        for (source, mut region) in copies {
            region.dst_offset += offset;
            ranges.push((region.dst_offset, region.size));
            page.copies.push((source, region));
        }
        page.used = offset + total;
        pending.bytes += total;
        Ok(RecordedBufferReadback {
            storage: page.storage.clone(),
            recorded,
            ranges,
            evidence: None,
        })
    }

    pub(in crate::gpu::game) fn flush_deferred_readbacks(&mut self) -> Result<(), Error> {
        let Some(batch) = self.submissions.recording.as_mut() else {
            return Ok(());
        };
        if batch.readbacks.pages.is_empty() {
            return Ok(());
        }
        let command = batch.command;
        let pending = std::mem::take(&mut batch.readbacks);
        self.end_rendering_scope();
        let device = &self.logical.device;
        if !pending.source.is_empty() {
            let barrier = vk::MemoryBarrier2::default()
                .src_stage_mask(pending.source)
                .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
                .dst_stage_mask(pending.destination)
                .dst_access_mask(vk::AccessFlags2::TRANSFER_READ);
            unsafe {
                device.cmd_pipeline_barrier2(
                    command,
                    &vk::DependencyInfo::default().memory_barriers(&[barrier]),
                );
            }
        }
        let mut host = Vec::with_capacity(pending.pages.len());
        let mut copies = 0;
        for page in &pending.pages {
            for (source, region) in &page.copies {
                unsafe {
                    device.cmd_copy_buffer(
                        command,
                        *source,
                        page.buffer,
                        std::slice::from_ref(region),
                    );
                }
                copies += 1;
            }
            host.push(
                vk::BufferMemoryBarrier2::default()
                    .src_stage_mask(vk::PipelineStageFlags2::COPY)
                    .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                    .dst_stage_mask(vk::PipelineStageFlags2::HOST)
                    .dst_access_mask(vk::AccessFlags2::HOST_READ)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .buffer(page.buffer)
                    .offset(0)
                    .size(page.used),
            );
        }
        unsafe {
            device.cmd_pipeline_barrier2(
                command,
                &vk::DependencyInfo::default().buffer_memory_barriers(&host),
            );
        }
        self.record_operation()?;
        use std::sync::atomic::{AtomicU64, Ordering};
        static BATCHES: AtomicU64 = AtomicU64::new(0);
        let batch = BATCHES.fetch_add(1, Ordering::Relaxed) + 1;
        if batch.is_power_of_two() {
            eprintln!(
                "vk.immutable_readback batches={batch} last_copies={copies} last_pages={} last_bytes={}",
                pending.pages.len(),
                pending.bytes
            );
        }
        Ok(())
    }
}
