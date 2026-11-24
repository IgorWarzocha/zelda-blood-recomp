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
        // Every slot is busy. Wait for the earliest actual ticket, not the
        // cyclic cursor (reuse can change that order). All tickets belong to
        // this presentation timeline; no unrelated later frontier is needed.
        let (index, ticket) = present.slots.iter().enumerate()
            .filter_map(|(index, slot)| slot.submitted.map(|ticket| (index, ticket)))
            .min_by_key(|(_, ticket)| ticket.value())
            .ok_or(Error::Phase)?;
        let _wait = platform::frame_trace::Span::begin(
            "present_slot_wait",
            format_args!("slots={} slot={index} ticket={ticket:?}", present.slots.len()),
        );
        self.wait_submitted(ticket)?;
        self.graphics.present.as_mut().ok_or(Error::Surface)?.slots[index].submitted = None;
        Ok(index)
    }
}
