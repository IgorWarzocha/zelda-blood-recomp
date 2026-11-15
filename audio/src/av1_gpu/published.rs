//! Physical mappings survive decoder reset and remain pinned by picture clones.
use super::*;

pub(super) struct ReadbackStorage {
    pub mapped: Mapped,
    video: Arc<VideoDevice>,
}

impl ReadbackStorage {
    pub fn new(video: Arc<VideoDevice>, size: usize) -> Result<Arc<Self>, String> {
        let mapped = Mapped::new(
            &video,
            size as u64,
            vk::BufferUsageFlags::TRANSFER_DST,
            true,
        )?;
        Ok(Arc::new(Self { mapped, video }))
    }
}

// SAFETY: only the decoder's unique Arc may submit writes. Published readers
// get an Arc only after completion and invalidation, and keep it through reads.
unsafe impl Send for ReadbackStorage {}
unsafe impl Sync for ReadbackStorage {}

impl Drop for ReadbackStorage {
    fn drop(&mut self) {
        // The decoder retires all work before dropping its ring ownership.
        self.mapped.destroy(&self.video);
    }
}

pub(crate) struct PublishedReadback {
    storage: Arc<ReadbackStorage>,
    size: usize,
}

impl PublishedReadback {
    pub(super) fn new(storage: Arc<ReadbackStorage>, size: usize) -> Self {
        Self { storage, size }
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        // SAFETY: constructor is used only after the ticket's timeline value
        // completes and noncoherent memory is invalidated. The Arc pins both
        // allocation and device, excluding ring reuse for this slice lifetime.
        unsafe { std::slice::from_raw_parts(self.storage.mapped.pointer, self.size) }
    }
}
