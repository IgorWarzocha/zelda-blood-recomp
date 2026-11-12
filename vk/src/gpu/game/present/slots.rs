//! Acquire/overlay storage is independent of swapchain image ownership.
use super::*;

impl GameRenderer {
    pub(super) fn available_present_slot(&mut self) -> Result<usize, Error> {
        let completed = self.poll_completed()?;
        let present = self.graphics.present.as_mut().ok_or(Error::Surface)?;
        for offset in 0..present.slots.len() {
            let index = (present.next_slot + offset) % present.slots.len();
            let slot = &mut present.slots[index];
            if slot
                .submitted
                .is_none_or(|ticket| completed.is_some_and(|done| done.covers(ticket)))
            {
                slot.submitted = None;
                return Ok(index);
            }
        }
        if present.slots.len() < MAX_PRESENTS_IN_FLIGHT {
            let acquire = unsafe {
                self.logical
                    .device
                    .create_semaphore(&vk::SemaphoreCreateInfo::default(), None)
            }
            .map_err(|result| Error::Present {
                stage: "grow_acquire_ring",
                result: result.as_raw(),
            })?;
            let index = present.slots.len();
            present.slots.push(PresentSlot {
                acquire,
                submitted: None,
            });
            eprintln!(
                "vk: present ring grew slots={} limit={MAX_PRESENTS_IN_FLIGHT}; physical tickets retained, per-image WSI ready semaphores unchanged",
                present.slots.len()
            );
            return Ok(index);
        }
        // The bounded overlap budget is exhausted. Reuse only after actual
        // physical completion; WSI queue acceptance does not release staging.
        let index = present.next_slot;
        let ticket = present.slots[index].submitted.ok_or(Error::Phase)?;
        self.wait_submitted(ticket)?;
        self.graphics.present.as_mut().ok_or(Error::Surface)?.slots[index].submitted = None;
        Ok(index)
    }
}
