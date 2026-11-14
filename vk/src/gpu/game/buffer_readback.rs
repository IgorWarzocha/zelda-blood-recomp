//! Immutable buffer snapshots, owned by a recording until real completion.
use super::super::buffer::Buffer;
use super::buffer_pool::Kind;
use super::submission::{Completed, DeviceLifetime, Submitted};
use super::{GameRenderer, Recorded, SubmittedBatch};
use crate::Error;
use ash::vk;
use ash::vk::Handle;
use std::sync::{Arc, Mutex};

mod deferred;
mod evidence;
mod scene;
pub(super) use deferred::DeferredReadbacks;
pub use evidence::{
    BufferReadbackCookie, BufferReadbackCookieFacts, BufferReadbackEvidence,
    BufferReadbackSourceFacts,
};

struct Storage {
    buffer: Mutex<Option<Buffer>>,
    lifetime: Arc<DeviceLifetime>,
}
impl Drop for Storage {
    fn drop(&mut self) {
        if let Some(buffer) = self
            .buffer
            .get_mut()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            // The recording's deferred-release Arc survives real completion;
            // CPU tickets survive it as needed. Only their final drop recycles.
            self.lifetime.recycle_buffer(Kind::Readback, buffer);
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct BufferReadback {
    pub buffer: u64,
    pub offset: u64,
    pub size: u64,
}

pub struct RecordedBufferReadback {
    storage: Arc<Storage>,
    recorded: Recorded,
    ranges: Vec<(u64, u64)>,
    evidence: Option<BufferReadbackEvidence>,
}
impl RecordedBufferReadback {
    pub fn recorded(&self) -> Recorded {
        self.recorded
    }
}

pub struct BufferReadbackTicket {
    storage: Arc<Storage>,
    submitted: Submitted,
    ranges: Vec<(u64, u64)>,
    evidence: Option<BufferReadbackEvidence>,
}
impl SubmittedBatch {
    pub fn bind_buffer_readback(
        self,
        recorded: RecordedBufferReadback,
    ) -> Result<BufferReadbackTicket, Error> {
        if !self.covers(recorded.recorded) {
            return Err(Error::Phase);
        }
        let mut evidence = recorded.evidence;
        if let Some(facts) = &mut evidence {
            if facts.recording_command_buffer != recorded.recorded.command_buffer() {
                return Err(Error::Phase);
            }
            facts.submitted = Some(self.submitted());
            let (body, prologue) = self.command_buffers();
            facts.submitted_command_buffer = Some(body);
            facts.publication_prologue = prologue;
        }
        Ok(BufferReadbackTicket {
            storage: recorded.storage,
            submitted: self.submitted(),
            ranges: recorded.ranges,
            evidence,
        })
    }
}
impl BufferReadbackTicket {
    /// Bounds simultaneous locks and nested mapping guards, not payload bytes.
    pub const MAX_BATCH_TICKETS: usize = 64;

    pub fn submitted(&self) -> Submitted {
        self.submitted
    }
    /// Exact copied payload, excluding staging padding. Not completion proof.
    pub fn byte_len(&self) -> u64 {
        self.ranges.iter().map(|r| r.1).sum()
    }
    pub fn retained_bytes(&self) -> u64 {
        self.byte_len()
    }
    /// Borrow the exact recorded ranges while completed staging stays mapped.
    /// No slice can escape the callback; its result is independent of the borrow.
    pub fn with_ranges<R>(
        &self,
        completed: &Completed,
        read: impl FnOnce(&[&[u8]]) -> R,
    ) -> Result<R, Error> {
        Self::with_batch_ranges(&[self], completed, |groups| read(&groups[0]))
    }

    /// Borrow completed immutable tickets in supplied ticket and range order.
    /// Duplicate storage is locked/mapped once. No payload is copied or waited
    /// for; the callback cannot retain slices or re-enter ticket borrowing.
    /// Partition larger batches at MAX_BATCH_TICKETS before calling this API.
    pub fn with_batch_ranges<R>(
        tickets: &[&Self],
        completed: &Completed,
        read: impl FnOnce(&[Vec<&[u8]>]) -> R,
    ) -> Result<R, Error> {
        if tickets.len() > Self::MAX_BATCH_TICKETS {
            return Err(Error::Unsupported);
        }
        if tickets
            .iter()
            .any(|ticket| !completed.covers(ticket.submitted))
        {
            return Err(Error::Phase);
        }
        let mut storages: Vec<_> = tickets.iter().map(|ticket| &*ticket.storage).collect();
        // All concurrent batches acquire a shared set in the same order.
        let identity = |storage: &Storage| storage as *const Storage as usize;
        storages.sort_unstable_by_key(|storage| identity(storage));
        storages.dedup_by(|a, b| std::ptr::eq(*a, *b));
        for storage in &storages {
            storage.lifetime.check_device_faults()?;
        }
        let result: Result<R, Error> = (|| {
            let guards: Result<Vec<_>, Error> = storages
                .iter()
                .map(|storage| storage.buffer.lock().map_err(|_| Error::Device))
                .collect();
            let guards = guards?;
            let buffers: Result<Vec<_>, Error> = guards
                .iter()
                .zip(&storages)
                .map(|(guard, storage)| {
                    Ok((
                        guard.as_ref().ok_or(Error::Missing)?,
                        &storage.lifetime.logical.device,
                    ))
                })
                .collect();
            with_mapped_storages(&buffers?, &[], |mapped| {
                let groups: Result<Vec<_>, Error> = tickets
                    .iter()
                    .map(|ticket| {
                        let index = storages
                            .binary_search_by_key(&identity(&ticket.storage), |storage| {
                                identity(storage)
                            })
                            .map_err(|_| Error::Phase)?;
                        ticket.mapped_ranges(mapped[index])
                    })
                    .collect();
                Ok(read(&groups?))
            })
        })();
        if result.is_err() {
            for storage in &storages {
                storage
                    .lifetime
                    .faulted
                    .store(true, std::sync::atomic::Ordering::Release);
            }
        }
        result
    }

    fn mapped_ranges<'a>(&self, bytes: &'a [u8]) -> Result<Vec<&'a [u8]>, Error> {
        self.ranges
            .iter()
            .map(|&(offset, size)| {
                let start = usize::try_from(offset).map_err(|_| Error::Memory)?;
                let size = usize::try_from(size).map_err(|_| Error::Memory)?;
                let end = start.checked_add(size).ok_or(Error::Memory)?;
                bytes.get(start..end).ok_or(Error::Memory)
            })
            .collect()
    }
}

fn with_mapped_storages<R>(
    buffers: &[(&Buffer, &ash::Device)],
    mapped: &[&[u8]],
    read: impl FnOnce(&[&[u8]]) -> Result<R, Error>,
) -> Result<R, Error> {
    let Some(((buffer, device), rest)) = buffers.split_first() else {
        return read(mapped);
    };
    buffer.with_mapped_bytes_range(device, 0, buffer.size, |bytes| {
        let mut next = Vec::with_capacity(mapped.len() + 1);
        next.extend_from_slice(mapped);
        next.push(bytes);
        with_mapped_storages(rest, &next, read)
    })?
}

impl GameRenderer {
    /// Publish actual imported-buffer GPU writes to the host domain without
    /// copying them. The returned recording still needs submission and physical
    /// completion before the caller may publish CPU-visible ownership/events.
    pub fn record_host_buffer_release(
        &mut self,
        requests: &[BufferReadback],
    ) -> Result<Recorded, Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if requests.is_empty() {
            return Err(Error::Memory);
        }
        for request in requests {
            let buffer = self.buffers.get(&request.buffer).ok_or(Error::Missing)?;
            if !buffer.is_imported()
                || request.size == 0
                || request
                    .offset
                    .checked_add(request.size)
                    .is_none_or(|end| end > buffer.size)
            {
                return Err(Error::Memory);
            }
        }
        let command = self.recording_command()?;
        super::graphics::command::memory_barrier(&self.logical.device, command);
        self.record_operation()?;
        self.note_buffer_ranges(requests.iter().map(|r| (r.buffer, r.offset, r.size)))?;
        self.recorded().ok_or(Error::Phase)
    }

    /// Copy after the producer, before any later operation can change its data.
    /// Buffer copies are byte-granular (unlike buffer/image copies or updates).
    pub fn record_buffer_readbacks(
        &mut self,
        requests: &[BufferReadback],
    ) -> Result<RecordedBufferReadback, Error> {
        self.record_buffer_readbacks_inner(requests, None)
    }

    /// Explicit diagnostic consumer: retain physical identities and update an
    /// eight-byte transfer marker inside this ticket's existing staging copy.
    pub fn record_buffer_readbacks_with_evidence(
        &mut self,
        requests: &[BufferReadback],
        cookies: &[BufferReadbackCookie],
    ) -> Result<RecordedBufferReadback, Error> {
        self.record_buffer_readbacks_inner(requests, Some(cookies))
    }

    fn record_buffer_readbacks_inner(
        &mut self,
        requests: &[BufferReadback],
        cookies: Option<&[BufferReadbackCookie]>,
    ) -> Result<RecordedBufferReadback, Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if requests.is_empty() {
            return Err(Error::Memory);
        }
        let mut total = 0u64;
        let mut copies = Vec::with_capacity(requests.len());
        let mut ranges = Vec::with_capacity(requests.len());
        for request in requests {
            let source = self.buffers.get(&request.buffer).ok_or(Error::Missing)?;
            if request.size == 0
                || request
                    .offset
                    .checked_add(request.size)
                    .is_none_or(|end| end > source.size)
            {
                return Err(Error::Memory);
            }
            copies.push((
                source.buffer,
                vk::BufferCopy::default()
                    .src_offset(request.offset)
                    .dst_offset(total)
                    .size(request.size),
            ));
            ranges.push((total, request.size));
            total = total.checked_add(request.size).ok_or(Error::Memory)?;
        }
        // A replay slice has a smaller soft budget; one operation is bounded
        // here before allocating, including pathological unsized descriptors.
        if total > 256 * 1024 * 1024 {
            eprintln!("vk: buffer snapshot {total} bytes exceeds the 256 MiB operation budget");
            return Err(Error::Memory);
        }
        let sources = cookies
            .map(|cookies| self.readback_source_facts(requests, cookies))
            .transpose()?;
        let marker = sources.as_ref().map(|_| evidence::marker());
        let marker_offset = total.checked_add(7).ok_or(Error::Memory)? & !7;
        let staging_size = if marker.is_some() {
            marker_offset.checked_add(8).ok_or(Error::Memory)?
        } else {
            total
        };
        let staging = self.pooled_buffer(Kind::Readback, staging_size)?;
        let result = (|| {
            let command = self.recording_command()?;
            let accesses = requests
                .iter()
                .map(|request| {
                    self.buffer_range_access(
                        request.buffer,
                        request.offset,
                        request.size,
                        vk::PipelineStageFlags2::COPY,
                        false,
                    )
                })
                .collect();
            self.order_accesses(command, accesses);
            copy_source_pieces(&self.logical.device, command, staging.buffer, &copies);
            if let Some(marker) = marker {
                unsafe {
                    self.logical.device.cmd_update_buffer(
                        command,
                        staging.buffer,
                        marker_offset,
                        &marker.to_le_bytes(),
                    );
                }
            }
            // Only the private copy must enter the host domain. Later shader
            // writes wait on their source's COPY reader through the ledger.
            let barrier = vk::BufferMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::COPY)
                .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                .dst_stage_mask(vk::PipelineStageFlags2::HOST)
                .dst_access_mask(vk::AccessFlags2::HOST_READ)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .buffer(staging.buffer)
                .offset(0)
                .size(staging_size);
            unsafe {
                self.logical.device.cmd_pipeline_barrier2(
                    command,
                    &vk::DependencyInfo::default().buffer_memory_barriers(&[barrier]),
                );
            }
            self.record_operation()?;
            self.note_buffer_ranges(requests.iter().map(|r| (r.buffer, r.offset, r.size)))?;
            let recorded = self.recorded().ok_or(Error::Phase)?;
            if recorded.command_buffer() != command.as_raw() {
                return Err(Error::Phase);
            }
            Ok((recorded, command))
        })();
        let evidence = match (result.as_ref(), sources, marker) {
            (Ok(&(recorded, command)), Some(sources), Some(marker_expected)) => {
                Some(BufferReadbackEvidence {
                    recorded,
                    submitted: None,
                    recording_command_buffer: command.as_raw(),
                    submitted_command_buffer: None,
                    publication_prologue: None,
                    queue: self.logical.queue.as_raw(),
                    command_pool: self.logical.pool.as_raw(),
                    staging_buffer: staging.buffer.as_raw(),
                    staging_memory: staging.memory.as_raw(),
                    staging_policy: "physically-retired-pool",
                    marker_offset,
                    marker_expected,
                    marker_observed: None,
                    sources,
                })
            }
            _ => None,
        };
        let storage = Arc::new(Storage {
            buffer: Mutex::new(Some(staging)),
            lifetime: self.lifetime.clone(),
        });
        let retained = storage.clone();
        self.defer_release(move |_| drop(retained));
        Ok(RecordedBufferReadback {
            storage,
            recorded: result?.0,
            ranges,
            evidence,
        })
    }
}

/// Destinations are disjoint slices of private staging. Source reads may be
/// reordered after their shared producer barrier, but Vulkan forbids overlapping
/// source regions within one copy command, even when destinations are disjoint.
pub(super) fn copy_source_pieces(
    device: &ash::Device,
    command: vk::CommandBuffer,
    destination: vk::Buffer,
    copies: &[(vk::Buffer, vk::BufferCopy)],
) {
    if copies.len() <= 1 {
        if let Some((source, region)) = copies.first() {
            unsafe {
                device.cmd_copy_buffer(command, *source, destination, std::slice::from_ref(region));
            }
        }
        return;
    }
    let mut order: Vec<usize> = (0..copies.len()).collect();
    order.sort_unstable_by_key(|&index| {
        let (source, region) = copies[index];
        (source.as_raw(), region.src_offset)
    });
    let mut batch = Vec::new();
    let mut source = vk::Buffer::null();
    let mut covered = 0u64;
    for index in order {
        let (next, region) = copies[index];
        if next != source || region.src_offset < covered {
            record_copy(device, command, source, destination, &batch);
            batch.clear();
            source = next;
            covered = 0;
        }
        covered = covered.max(region.src_offset.saturating_add(region.size));
        batch.push(region);
    }
    record_copy(device, command, source, destination, &batch);
}

fn record_copy(
    device: &ash::Device,
    command: vk::CommandBuffer,
    source: vk::Buffer,
    destination: vk::Buffer,
    regions: &[vk::BufferCopy],
) {
    if !regions.is_empty() {
        unsafe { device.cmd_copy_buffer(command, source, destination, regions) };
    }
}
