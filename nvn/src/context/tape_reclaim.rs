//! Restart a required allocation after physical reclamation, at its owner
//! boundary rather than inside allocator, query-page or resource locks.
use super::Context;
use crate::Error;
use ash::vk;
use std::sync::Weak;

impl Context {
    /// A reclaim hint is not a memory reservation. Drop arena-owned idle
    /// backing across the device before retrying the actual allocator.
    pub(crate) fn reclaim_idle_capacity(&self, role: &'static str, images: bool) -> bool {
        let (pages, bytes) = self.upload_arenas.reclaim_idle();
        let renderer = self.renderer.reclaim_idle_storage(images);
        // VMA releases an empty block when its last lease returns. There is
        // no separate idle-block cache to trim.
        let blocks = false;
        if pages != 0 || renderer || blocks {
            platform::frame_trace::event(
                "nvn_upload_pressure",
                format_args!(
                    "edge=shared-reclaim role={role} idle_pages_released={pages} idle_buffer_bytes={bytes} renderer_reclaimed={renderer} allocator_blocks_trimmed={blocks}"
                ),
            );
            true
        } else {
            false
        }
    }

    /// The operation owns only fresh, unsubmitted products. On failure it
    /// must unwind every lock that a tape destructor can need before retry.
    pub(crate) fn allocate_required<T>(
        &self,
        role: &'static str,
        mut allocate: impl FnMut() -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut result = allocate();
        if !oom(&result) {
            return result;
        }
        if self.reclaim_idle_capacity(role, true) {
            result = allocate();
        }
        if !oom(&result) {
            return result;
        }
        let Some(cache) = self.tape_retirement.get().and_then(Weak::upgrade) else {
            return result;
        };
        let begin = platform::frame_trace::now_ns();
        let mut retries = 0;
        // An advisory cohort may already be reclaiming only part of the
        // idle cache. Permit one further cut for this allocation's own
        // demand; never wait for in-flight GPU work or future cohorts.
        for _ in 0..2 {
            if !oom(&result) {
                break;
            }
            let Some(mut ticket) = cache.reclaim_for_allocation()? else {
                break;
            };
            while oom(&result) && cache.wait_reclaim_step(&mut ticket)? {
                retries += 1;
                result = allocate();
                if oom(&result) && self.reclaim_idle_capacity(role, true) {
                    result = allocate();
                }
            }
        }
        if retries != 0 {
            platform::frame_trace::event(
                "nvn_tape_reclaim_allocation",
                format_args!(
                    "role={role} retries={retries} success={} begin_ns={begin} end_ns={}",
                    result.is_ok(),
                    platform::frame_trace::now_ns(),
                ),
            );
        }
        result
    }
}

fn oom<T>(result: &Result<T, Error>) -> bool {
    matches!(
        result,
        Err(Error::Vulkan(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY))
    )
}
