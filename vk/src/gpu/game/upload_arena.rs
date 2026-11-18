//! Immutable upload slices belong to one physical recording, never a ring.
use super::{GameRenderer, buffer_pool::Kind};
use crate::{Error, gpu::buffer::Buffer};
use ash::vk;

const PAGE_BYTES: u64 = 4 * 1024 * 1024;
const ALIGNMENT: u64 = 256;
const PREFIX_BYTES: u64 = 64 * 1024 * 1024;

pub(super) struct Page {
    pub buffer: Buffer,
    used: u64,
}

impl GameRenderer {
    pub(super) fn stage_upload(&mut self, bytes: &[u8]) -> Result<(vk::Buffer, u64), Error> {
        if bytes.is_empty() {
            return Err(Error::Memory);
        }
        self.transfer_recording_command()?;
        let size = bytes.len() as u64;
        let available = self
            .submissions
            .recording
            .as_ref()
            .and_then(|batch| batch.upload_pages.last())
            .and_then(|page| {
                let offset = page.used.checked_add(ALIGNMENT - 1)? & !(ALIGNMENT - 1);
                (size <= page.buffer.size.checked_sub(offset)?).then_some(offset)
            });
        let offset = if let Some(offset) = available {
            offset
        } else {
            self.submit_upload_prefix()?;
            self.transfer_recording_command()?;
            // Earlier submissions can finish while this body is still being
            // recorded. Retire their pages before growing the mapped arena.
            self.poll_completed()?;
            let capacity = size
                .max(PAGE_BYTES)
                .checked_next_power_of_two()
                .ok_or(Error::Memory)?;
            let buffer = self.pooled_buffer(Kind::Upload, capacity)?;
            self.submissions
                .recording
                .as_mut()
                .ok_or(Error::Phase)?
                .upload_pages
                .push(Page { buffer, used: 0 });
            0
        };
        let page = self
            .submissions
            .recording
            .as_mut()
            .and_then(|batch| batch.upload_pages.last_mut())
            .ok_or(Error::Phase)?;
        // No CPU writes can revisit an earlier slice, even if the GPU has not
        // started it. Completion-owned recycling is the only way to reuse bytes.
        page.buffer.upload(&self.logical.device, offset, bytes)?;
        page.used = offset.checked_add(size).ok_or(Error::Memory)?;
        Ok((page.buffer.buffer, offset))
    }

    fn submit_upload_prefix(&mut self) -> Result<(), Error> {
        let Some(batch) = self.submissions.recording.as_ref() else {
            return Ok(());
        };
        let bytes = batch
            .upload_pages
            .iter()
            .map(|page| page.buffer.capacity)
            .sum::<u64>();
        if batch.operations == 0 || bytes < PREFIX_BYTES {
            return Ok(());
        }
        // Every returned staging slice has already acquired its copy command
        // before the next stage_upload call. Submit that useful prefix before
        // allocating more immutable source bytes; later detiles/consumers keep
        // their normal queue dependencies and resource ownership.
        let submitted = self
            .flush_recorded("upload-page-budget")?
            .ok_or(Error::Phase)?;
        use std::sync::atomic::{AtomicU64, Ordering};
        static PREFIXES: AtomicU64 = AtomicU64::new(0);
        let prefixes = PREFIXES.fetch_add(1, Ordering::Relaxed) + 1;
        if prefixes.is_power_of_two() {
            eprintln!(
                "vk.upload_prefix prefixes={prefixes} staging_bytes={bytes} submitted={}; queue acceptance only, immutable pages recycle after physical completion",
                submitted.submitted().value()
            );
        }
        Ok(())
    }

    pub(super) fn seal_upload_pages(&mut self) {
        let pages = self
            .submissions
            .recording
            .as_mut()
            .map(|batch| std::mem::take(&mut batch.upload_pages))
            .unwrap_or_default();
        if pages.len() >= 16 {
            eprintln!(
                "vk: immutable upload recording pages={} used_bytes={} allocated_bytes={}; disjoint slices, recycling requires physical completion",
                pages.len(),
                pages.iter().map(|page| page.used).sum::<u64>(),
                pages
                    .iter()
                    .map(|page| page.buffer.allocation_size)
                    .sum::<u64>()
            );
        }
        for page in pages {
            self.defer_buffer_recycle(Kind::Upload, page.buffer);
        }
    }
}
