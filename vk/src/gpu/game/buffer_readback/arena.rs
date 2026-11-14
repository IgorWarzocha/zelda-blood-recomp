//! Immutable staging slices share a page only within one physical recording.
use super::*;

const PAGE_BYTES: u64 = 64 * 1024;
const ALIGNMENT: u64 = 8;
pub(super) const PENDING_BYTES: u64 = 4 * 1024 * 1024;

pub(super) struct Page {
    pub(super) storage: Arc<Storage>,
    pub(super) buffer: vk::Buffer,
    pub(super) memory: vk::DeviceMemory,
    capacity: u64,
    pub(super) used: u64,
    // Only caller-proven immutable sources may postpone their actual copies.
    pub(super) copies: Vec<(vk::Buffer, vk::BufferCopy)>,
}

#[derive(Default)]
pub(in crate::gpu::game) struct RecordingReadbacks {
    pub(super) pages: Vec<Page>,
    bytes: u64,
    pub(super) immutable_bytes: u64,
    pub(super) source: vk::PipelineStageFlags2,
    pub(super) destination: vk::PipelineStageFlags2,
}

pub(super) struct Slice {
    pub(super) storage: Arc<Storage>,
    pub(super) buffer: vk::Buffer,
    pub(super) memory: vk::DeviceMemory,
    pub(super) offset: u64,
    pub(super) page: usize,
}

impl GameRenderer {
    pub(in crate::gpu::game::buffer_readback) fn reserve_readback(
        &mut self,
        size: u64,
    ) -> Result<Slice, Error> {
        if size == 0 {
            return Err(Error::Memory);
        }
        // Immutable fault snapshots need not end an otherwise compatible draw
        // scope. Ordinary snapshots still acquire their non-draw copy command.
        self.draw_recording_command()?;
        let pending = &self
            .submissions
            .recording
            .as_ref()
            .ok_or(Error::Phase)?
            .readbacks;
        if pending.bytes.checked_add(size).ok_or(Error::Memory)? > PENDING_BYTES {
            self.flush_deferred_readbacks()?;
        }
        let fits = self
            .submissions
            .recording
            .as_ref()
            .ok_or(Error::Phase)?
            .readbacks
            .pages
            .last()
            .is_some_and(|page| {
                let aligned = (page.used + ALIGNMENT - 1) & !(ALIGNMENT - 1);
                page.capacity
                    .checked_sub(aligned)
                    .is_some_and(|available| size <= available)
            });
        if !fits {
            let buffer = self.pooled_buffer(Kind::Readback, size.max(PAGE_BYTES))?;
            let handle = buffer.buffer;
            let memory = buffer.memory;
            let capacity = buffer.size;
            let storage = Arc::new(Storage {
                buffer: Mutex::new(Some(buffer)),
                lifetime: self.lifetime.clone(),
            });
            // Install the physical owner before any copy can reference its
            // slice. Failed recording/submission retains that same owner.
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
                    memory,
                    capacity,
                    used: 0,
                    copies: Vec::new(),
                });
        }
        let pending = &mut self
            .submissions
            .recording
            .as_mut()
            .ok_or(Error::Phase)?
            .readbacks;
        let page_index = pending.pages.len().checked_sub(1).ok_or(Error::Phase)?;
        let page = &mut pending.pages[page_index];
        let offset = (page.used + ALIGNMENT - 1) & !(ALIGNMENT - 1);
        page.used = offset.checked_add(size).ok_or(Error::Memory)?;
        pending.bytes = pending.bytes.checked_add(size).ok_or(Error::Memory)?;
        Ok(Slice {
            storage: page.storage.clone(),
            buffer: page.buffer,
            memory: page.memory,
            offset,
            page: page_index,
        })
    }
}
