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
        let Some(release) = self
            .aliases
            .host_observation(slice.address()..slice.address() + slice.size())
        else {
            return Ok((Sample::Device(slice), false));
        };
        // The page receipt is for publishing the entire page. An unrelated
        // write elsewhere on that guarded page cannot invalidate this exact
        // release: every overlapping alias/writer removes it before commit.
        if let Some(value) = release.observed(slice.address())? {
            return Ok((Sample::Value(value), true));
        }
        let observation = release.receipt().host_observation(&slice)
            .unwrap_or_else(|| release.receipt().clone().into());
        if !observation.completed().map_err(fault)? {
            drop(state);
            self.remember_sdk_read(at, N as u64, true)?;
            return Ok((Sample::Wait(observation), false));
        }
        let mut value = [0; N];
        // The device lock excludes admission between checking the exact raw
        // release and copying. Native CPU stores cannot pass the live guard.
        unsafe { slice.copy_host_raw(&mut value) }.map_err(fault)?;
        release.remember(slice.address(), &value)?;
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
