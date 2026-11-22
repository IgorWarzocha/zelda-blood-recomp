//! Queue waits can consume a still-current device event producer without
//! observing its word on the CPU. Canonical raw authority independently qualifies
//! that exact word; publication and external stores revoke this eligibility.
use super::*;

impl Resources {
    pub(in crate::graphics) fn event_producer(
        &self,
        space: &SharedSpace,
        word: &EventWord,
    ) -> Result<Option<(u32, nvn::Submission)>, BootFault> {
        let slice = word.physical()?;
        let address = word.address();
        let memory = space
            .lock()
            .map_err(|_| BootFault::Poisoned { what: "memory" })?;
        if !memory.readable(GuestAddr::new(address), 4) {
            return Err(BootFault::Memory {
                detail: memory::Error::Unreadable {
                    addr: address,
                    size: 4,
                },
            });
        }
        if !memory
            .cpu_guard()
            .is_some_and(|guard| guard.overlaps(address, 4))
        {
            return Ok(None);
        }
        let state = self.coherence.authority.lock()?;
        if state.guards.at(address).is_none()
            || state
                .images
                .get(&(address & !(PAGE_SIZE - 1)))
                .is_some_and(|row| {
                    row.iter().any(|image| {
                        image
                            .parts
                            .iter()
                            .any(|part| part.cpu.start < address + 4 && part.cpu.end > address)
                    })
                })
        {
            return Ok(None);
        }
        let Some((range, owner)) = state.raw.overlaps(address..address + 4).next() else {
            return Ok(None);
        };
        if range != (address..address + 4) || owner.0.serial != word.backing_serial() {
            return Ok(None);
        }
        Ok(self.aliases.event_producer(slice.address()))
    }
}
