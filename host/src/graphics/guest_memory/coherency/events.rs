//! Queue waits can consume a still-current device event producer without
//! observing its word on the CPU. SDK reads additionally verify its exact
//! physical completion and fault verdict before returning the proved scalar. Canonical raw authority independently qualifies
//! that exact word; publication and external stores revoke this eligibility.
use super::*;

pub(in crate::graphics) enum EventValue {
    Cpu(u32),
    Device(u32, nvn::Submission),
    Pending(nvn::Submission),
    Publish,
}

impl Resources {
    /// A cheap nomination, not permission to skip the live guard/alias check.
    pub(in crate::graphics) fn event_producer_hint(&self, word: &EventWord) -> Option<u32> {
        self.aliases
            .event_producer(word.physical_address())
            .map(|(value, _)| value)
    }

    /// Cold, bounded diagnostics borrow current authority without publishing or
    /// sampling guarded bytes. A retained proof here is descriptive, not qualified.
    pub(in crate::graphics) fn event_wait_diagnostic(
        &self,
        space: &SharedSpace,
        word: &EventWord,
    ) -> Result<String, BootFault> {
        word.check_live()?;
        let physical = word.physical_address();
        let address = word.address();
        let memory = space
            .lock()
            .map_err(|_| BootFault::Poisoned { what: "memory" })?;
        let guarded = memory
            .cpu_guard()
            .is_some_and(|guard| guard.overlaps(address, 4));
        let state = self.coherence.authority.lock()?;
        let raw = state
            .raw
            .overlaps(address..address + 4)
            .next()
            .map(|(range, owner)| (range, owner.0.serial));
        let retained = self
            .aliases
            .event_producer(physical)
            .map(|(value, receipt)| (value, receipt.value()));
        Ok(format!(
            "physical={} pool={} guarded={guarded} guard_generation={:?} cpu_writer={:?} raw_owner={raw:?} retained_event={retained:?}",
            physical,
            word.backing_serial(),
            state.guards.at(address),
            state.versions.at(address).map(|receipt| receipt.0.value()),
        ))
    }

    pub(in crate::graphics) fn observe_event(
        &self,
        space: &SharedSpace,
        word: &EventWord,
        device_order: bool,
    ) -> Result<EventValue, BootFault> {
        word.check_live()?;
        let address = word.address();
        let at = GuestAddr::new(address);
        let memory = locked_space(space)?;
        if !memory
            .cpu_guard()
            .is_some_and(|guard| guard.overlaps(address, 4))
        {
            if device_order && word.is_direct_coherent() {
                if let Some((value, receipt)) =
                    self.aliases.event_observation(word.physical_address())
                    && !receipt.completed().map_err(fault)?
                {
                    return Ok(match value {
                        Some(value) => EventValue::Device(value, receipt),
                        None => EventValue::Pending(receipt),
                    });
                }
                if let Some(receipt) = self
                    .coherence
                    .authority
                    .in_flight_direct_write(address, 4)?
                {
                    return Ok(EventValue::Pending(receipt));
                }
            }
            return memory.atomic_load_u32(at).map(EventValue::Cpu).map_err(mem);
        }
        if !memory.readable(at, 4) {
            return Err(mem(memory::Error::Unreadable {
                addr: address,
                size: 4,
            }));
        }
        let state = self.coherence.authority.lock()?;
        if device_order
            && state.guards.at(address).is_some()
            && state
                .raw
                .overlaps(address..address + 4)
                .next()
                .is_some_and(|(range, owner)| {
                    range == (address..address + 4) && owner.0.serial == word.backing_serial()
                })
            && state
                .images
                .get(&(address & !(PAGE_SIZE - 1)))
                .is_none_or(|row| {
                    row.iter().all(|image| {
                        image
                            .parts
                            .iter()
                            .all(|part| part.cpu.start >= address + 4 || part.cpu.end <= address)
                    })
                })
            && let Some((value, receipt)) = self.aliases.event_observation(word.physical_address())
            && state.versions.at(address).is_some_and(|writer| {
                writer.0.same_timeline(&receipt) && writer.0.value() >= receipt.value()
            })
        {
            if let Some(value) = value {
                return Ok(EventValue::Device(value, receipt));
            }
            if let Some(mapping) = word.raw_mapping() {
                if !receipt.completed().map_err(fault)? {
                    return Ok(EventValue::Pending(receipt));
                }
                // The original ADD recorded a four-byte host release.
                // The live guard, mapping and exact alias owner are still
                // held; later overlapping writes revoked this proof.
                let mut bytes = [0; 4];
                unsafe { mapping.copy_host_raw(&mut bytes) }.map_err(fault)?;
                return Ok(EventValue::Device(u32::from_le_bytes(bytes), receipt));
            }
        }
        if state.canonical_operand(address, 4) {
            // Same loan from authority through the canonical alias load; the
            // surrounding page can be GPU-owned without owning these bytes.
            return memory
                .canonical_atomic_load_u32(at)
                .map(EventValue::Cpu)
                .map_err(mem);
        }
        Ok(EventValue::Publish)
    }
}
