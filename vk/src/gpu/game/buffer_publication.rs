//! CPU publication belongs before the recorded body, including internal flushes.
use super::buffer_pool::Kind;
use super::{GameRenderer, Recorded, SubmittedBatch};
use crate::Error;
use ash::vk;
use std::ops::Range;
use std::sync::Arc;
mod barriers;

pub struct BufferUpload {
    pub offset: u64,
    source: Arc<Vec<u8>>,
    range: Range<usize>,
}

impl BufferUpload {
    /// Own the original immutable capture, not a guest mapping or a mutable
    /// comparison baseline. Only this checked slice is a publication payload.
    pub fn from_shared(
        offset: u64,
        source: Arc<Vec<u8>>,
        range: Range<usize>,
    ) -> Result<Self, Error> {
        if source.get(range.clone()).is_none() {
            return Err(Error::Memory);
        }
        Ok(Self {
            offset,
            source,
            range,
        })
    }

    pub fn bytes(&self) -> &[u8] {
        &self.source[self.range.clone()]
    }

    /// Joining needs adjacency in both coordinate systems and one original
    /// capture. Destination adjacency alone would bridge independent owners.
    pub fn try_join(&mut self, next: &Self) -> bool {
        if self.offset.checked_add(self.range.len() as u64) != Some(next.offset)
            || self.range.end != next.range.start
            || !Arc::ptr_eq(&self.source, &next.source)
        {
            return false;
        }
        self.range.end = next.range.end;
        true
    }
}

/// The source retains its canonical lifetime and its recorded/submitted ranges.
/// Preparation must not wait for this recording's completion or call the renderer.
pub trait BufferPublication: Send + Sync {
    /// Declared by the renderer at actual GPU use, not descriptor preparation:
    /// an internal flush while resolving other resources cannot consume it.
    fn touch(&self, offset: u64, size: u64) -> Result<(), Error>;
    /// An unconditional copy has recorded every destination byte. This does
    /// not read its previous value, claim guest-writer ownership or prove
    /// submission/completion. Earlier source touches remain independently valid.
    fn overwrite(&self, offset: u64, size: u64) -> Result<(), Error> {
        self.touch(offset, size)
    }
    /// Exact destinations of one successfully recorded copy. There is no
    /// intervening source touch within this batch. Owners may merge bookkeeping
    /// once while the default preserves the original per-range callback order.
    fn overwrite_ranges(&self, ranges: &[(u64, u64)]) -> Result<(), Error> {
        for &(offset, size) in ranges {
            self.overwrite(offset, size)?;
        }
        Ok(())
    }
    fn prepare(&self, last: Recorded) -> Result<Vec<BufferUpload>, Error>;
    /// The body's own CPU prologue is frozen. Later recordings follow it in
    /// command order; this conveys neither queue acceptance nor completion.
    fn sealed(&self, _last: Recorded) -> Result<(), Error> {
        Ok(())
    }
    fn submitted(&self, batch: SubmittedBatch) -> Result<(), Error>;
}

pub(super) struct PublicationUse {
    pub buffer: vk::Buffer,
    pub size: u64,
    pub imported: bool,
    pub source: Arc<dyn BufferPublication>,
}

struct UploadBatch {
    target: vk::Buffer,
    imported: bool,
    regions: Vec<vk::BufferCopy>,
    payloads: Vec<BufferUpload>,
}

impl GameRenderer {
    pub fn set_buffer_publication(
        &mut self,
        id: u64,
        source: Arc<dyn BufferPublication>,
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let buffer = self.buffers.get_mut(&id).ok_or(Error::Missing)?;
        if self.buffer_publications.contains_key(&id) {
            return Err(Error::Missing);
        }
        self.buffer_publications.insert(id, source);
        // A source may attach after an earlier use in this same recording.
        // Its next actual use must retain the newly attached publication.
        buffer.recorded_use = None;
        Ok(())
    }

    pub(super) fn prepare_buffer_publications(
        &mut self,
        last: Recorded,
    ) -> Result<Option<vk::CommandBuffer>, Error> {
        let _trace = platform::frame_trace::Span::begin(
            "prologue_prepare",
            format_args!("recorded={last:?}"),
        );
        let sources: Vec<_> = self
            .submissions
            .recording
            .as_ref()
            .ok_or(Error::Phase)?
            .publications
            .iter()
            .map(|(&id, use_)| {
                (
                    id,
                    use_.buffer,
                    use_.size,
                    use_.imported,
                    use_.source.clone(),
                )
            })
            .collect();
        let mut batches = Vec::new();
        let mut bytes = 0u64;
        for (id, target, size, imported, source) in sources {
            let mut regions = Vec::new();
            let mut payloads = Vec::new();
            for upload in source.prepare(last)? {
                if upload.bytes().is_empty() {
                    continue;
                }
                let copy_size = upload.bytes().len() as u64;
                if upload
                    .offset
                    .checked_add(copy_size)
                    .is_none_or(|end| end > size)
                {
                    return Err(Error::Memory);
                }
                self.ensure_buffer_resident(id, upload.offset, copy_size)?;
                let offset = bytes;
                bytes = bytes.checked_add(copy_size).ok_or(Error::Memory)?;
                regions.push(
                    vk::BufferCopy::default()
                        .src_offset(offset)
                        .dst_offset(upload.offset)
                        .size(copy_size),
                );
                payloads.push(upload);
            }
            if !regions.is_empty() {
                batches.push(UploadBatch {
                    target,
                    imported,
                    regions,
                    payloads,
                });
            }
        }
        if bytes == 0 {
            return Ok(None);
        }
        // A long preparation pass can outlive older physical submissions.
        // Reclaim only those owners, never flush or retire the current body.
        self.poll_completed()?;
        let staging = self.pooled_buffer(Kind::Upload, bytes)?;
        let result = (|| {
            // Publication sources already own their immutable snapshots. Copy
            // directly into disjoint mapped slices, not another full-size Vec.
            for batch in &mut batches {
                for (region, payload) in batch.regions.iter().zip(&batch.payloads) {
                    staging.upload(&self.logical.device, region.src_offset, payload.bytes())?;
                }
                batch.payloads.clear();
            }
            let command = self.acquire_command_buffer()?;
            unsafe {
                self.logical
                    .device
                    .begin_command_buffer(
                        command,
                        &vk::CommandBufferBeginInfo::default()
                            .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                    )
                    .map_err(|_| Error::Submit)?;
            }
            let dependencies = barriers::PublicationDependencies::new(&batches);
            let generation = self
                .submissions
                .recording
                .as_ref()
                .ok_or(Error::Phase)?
                .generation;
            let trace = self.trace_gpu_begin(command, "prologue", generation);
            dependencies.before(&self.logical.device, command);
            let mut prior_imported = false;
            for batch in &batches {
                if batch.imported && prior_imported {
                    barriers::order_copies(&self.logical.device, command);
                }
                prior_imported |= batch.imported;
                // One copy command requires nonoverlapping destination ranges.
                // Unordered/overlapping third-party publications retain their
                // original copy order with real COPY write dependencies.
                let disjoint = batch
                    .regions
                    .windows(2)
                    .all(|pair| pair[0].dst_offset + pair[0].size <= pair[1].dst_offset);
                if disjoint {
                    unsafe {
                        self.logical.device.cmd_copy_buffer(
                            command,
                            staging.buffer,
                            batch.target,
                            &batch.regions,
                        );
                    }
                } else {
                    for (index, region) in batch.regions.iter().enumerate() {
                        if index != 0 {
                            barriers::order_copies(&self.logical.device, command);
                        }
                        unsafe {
                            self.logical.device.cmd_copy_buffer(
                                command,
                                staging.buffer,
                                batch.target,
                                std::slice::from_ref(region),
                            );
                        }
                    }
                }
            }
            dependencies.after(&self.logical.device, command);
            self.trace_gpu_end(command, trace);
            unsafe { self.logical.device.end_command_buffer(command) }
                .map_err(|_| Error::Submit)?;
            Ok(command)
        })();
        // Even a failed submit keeps all source/staging ownership sticky.
        self.defer_buffer_recycle(Kind::Upload, staging);
        result.map(Some)
    }
}
