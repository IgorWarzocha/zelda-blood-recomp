//! Read a GPU-owned SDK operand without admitting its page to the guest CPU.
use super::*;

pub(in crate::graphics) enum Sample<const N: usize> {
    Value([u8; N]),
    Wait(nvn::HostObservation),
    Device(nvn::PhysicalSlice),
    Unavailable,
}

impl Resources {
    /// Learn only a real CPU consumer's exact guarded bytes. Demand has no
    /// authority and does not retain the pool after its retirement.
    pub(in crate::graphics) fn remember_sdk_read(
        &self,
        at: u64,
        size: u64,
        blocked: bool,
    ) -> Result<(), BootFault> {
        let Some(end) = at.checked_add(size) else { return Ok(()); };
        let page = at & !(PAGE_SIZE - 1);
        if size == 0 || end - page > PAGE_SIZE {
            return Ok(());
        }
        let state = self.coherence.authority.lock()?;
        if state.guards.at(page).is_none()
            || state.images.get(&page).is_some_and(|row| row.iter().any(|image| {
                image.parts.iter().any(|part| part.cpu.start < end && part.cpu.end > at)
            }))
        {
            return Ok(());
        }
        let Some((range, owner)) = state.raw.overlaps(at..end).next() else { return Ok(()); };
        if range != (at..end) || !owner.0.direct_publication(true) {
            return Ok(());
        }
        let serial = owner.0.serial;
        drop(state);
        for wait in self.coherence.fault_releases.remember(page, &[(serial, at..end)], blocked) {
            wait.record();
        }
        Ok(())
    }

    pub(in crate::graphics) fn sample_raw<const N: usize>(
        &self,
        mem: &memory::AddressSpace,
        at: u64,
    ) -> Result<Sample<N>, BootFault> {
        self.sample_raw_observed(mem, at).map(|(sample, _)| sample)
    }

    /// Lend a resident word or an already completed CPU observation. A native
    /// predicate preview must not poll completion or create a host observation.
    pub(in crate::graphics::guest_memory) fn preview_raw_operand<const N: usize>(
        &self,
        mem: &memory::AddressSpace,
        at: u64,
    ) -> Result<Sample<N>, BootFault> {
        let state = self.coherence.authority.lock()?;
        let Some(slice) = state.raw_operand::<N>(mem, at)? else {
            return Ok(Sample::Unavailable);
        };
        if slice.has_raw_host_mapping()
            && let Some(release) = self
                .aliases
                .host_observation(slice.address()..slice.address() + slice.size())
            && let Some(value) = release.observed(slice.address())?
        {
            return Ok(Sample::Value(value));
        }
        Ok(Sample::Device(slice))
    }

    pub(in crate::graphics::guest_memory) fn sample_raw_observed<const N: usize>(
        &self,
        mem: &memory::AddressSpace,
        at: u64,
    ) -> Result<(Sample<N>, bool), BootFault> {
        let state = self.coherence.authority.lock()?;
        let Some(slice) = state.raw_operand::<N>(mem, at)? else {
            return Ok((Sample::Unavailable, false));
        };
        if !slice.has_raw_host_mapping() {
            return Ok((Sample::Device(slice), false));
        }
        let start = slice.address();
        let end = start + slice.size();
        let single = self.aliases.host_observation(start..end);
        if let Some(release) = &single
            && let Some(value) = release.observed(start)?
        {
            return Ok((Sample::Value(value), true));
        }
        // Exact scalar bytes can cross release intervals (or two points in
        // one broad release). Do not widen their wait to a common batch tail.
        let mut cursor = start;
        let mut pending = None;
        for (part, release) in self.aliases.host_observation_parts(start..end) {
            if part.start != cursor {
                break;
            }
            let retained = slice.slice(part.start - start, part.end - part.start).map_err(fault)?;
            let receipt = release.receipt();
            if let Some(point) = receipt.host_observation(&retained) {
                if pending.is_none() && !point.completed().map_err(fault)? {
                    pending = Some(point);
                }
            } else {
                let mut lo = 0;
                for hi in receipt.host_observation_boundaries(&retained)
                    .into_iter().chain(std::iter::once(retained.size()))
                {
                    let fragment = retained.slice(lo, hi - lo).map_err(fault)?;
                    let observation = receipt.host_observation(&fragment)
                        .unwrap_or_else(|| receipt.clone().into());
                    if pending.is_none() && !observation.completed().map_err(fault)? {
                        pending = Some(observation);
                    }
                    lo = hi;
                }
            }
            cursor = part.end;
        }
        if cursor != end {
            return Ok((Sample::Device(slice), false));
        }
        if let Some(observation) = pending {
            drop(state);
            self.remember_sdk_read(at, N as u64, true)?;
            return Ok((Sample::Wait(observation), false));
        }
        let mut value = [0; N];
        // The device lock excludes admission between checking the exact raw
        // release and copying. Native CPU stores cannot pass the live guard.
        unsafe { slice.copy_host_raw(&mut value) }.map_err(fault)?;
        if let Some(release) = single {
            release.remember(slice.address(), &value)?;
        }
        drop(state);
        self.remember_sdk_read(at, N as u64, false)?;
        Ok((Sample::Value(value), false))
    }
}

impl authority::State {
    /// Both preview and CPU observation qualify the same guarded physical bytes.
    /// Their caller keeps this authority loan for the observation it performs.
    fn raw_operand<const N: usize>(
        &self,
        mem: &memory::AddressSpace,
        at: u64,
    ) -> Result<Option<nvn::PhysicalSlice>, BootFault> {
        let Some(end) = at.checked_add(N as u64) else {
            return Ok(None);
        };
        let page = at & !(PAGE_SIZE - 1);
        if N == 0
            || end - page > PAGE_SIZE
            || self.guards.at(page).is_none()
            || !mem.readable(GuestAddr::new(at), N as u64)
            || self.images.get(&page).is_some_and(|row| {
                row.iter().any(|image| {
                    image
                        .parts
                        .iter()
                        .any(|part| part.cpu.start < end && part.cpu.end > at)
                })
            })
        {
            return Ok(None);
        }
        let Some((range, owner)) = self.raw.overlaps(at..end).next() else {
            return Ok(None);
        };
        if range != (at..end) {
            return Ok(None);
        }
        owner.0.cpu_slice(at, N as u64).map(Some)
    }
}
