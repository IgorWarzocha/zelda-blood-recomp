//! Read a GPU-owned SDK operand without admitting its page to the guest CPU.
use super::*;

pub(in crate::graphics) enum Sample<const N: usize> {
    Value([u8; N]),
    Wait(nvn::Submission),
    Device(nvn::PhysicalSlice),
    Unavailable,
}

impl Resources {
    pub(in crate::graphics) fn sample_raw<const N: usize>(
        &self,
        mem: &memory::AddressSpace,
        at: u64,
    ) -> Result<Sample<N>, BootFault> {
        self.sample_raw_observed(mem, at).map(|(sample, _)| sample)
    }

    pub(in crate::graphics) fn sample_predicate(
        &self,
        mem: &memory::AddressSpace,
        at: u64,
    ) -> Result<Sample<8>, BootFault> {
        let (sample, retained) = self.sample_raw_observed(mem, at)?;
        if matches!(sample, Sample::Value(_)) {
            platform::frame_trace::event(
                "nvn_predicate_observation",
                format_args!("address={at} retained={retained}"),
            );
        }
        Ok(sample)
    }

    fn sample_raw_observed<const N: usize>(
        &self,
        mem: &memory::AddressSpace,
        at: u64,
    ) -> Result<(Sample<N>, bool), BootFault> {
        let Some(end) = at.checked_add(N as u64) else {
            return Ok((Sample::Unavailable, false));
        };
        let page = at & !(PAGE_SIZE - 1);
        let state = self.coherence.authority.lock()?;
        if N == 0
            || end - page > PAGE_SIZE
            || state.guards.at(page).is_none()
            || !mem.readable(GuestAddr::new(at), N as u64)
            || state.images.get(&page).is_some_and(|row| {
                row.iter().any(|image| {
                    image
                        .parts
                        .iter()
                        .any(|part| part.cpu.start < end && part.cpu.end > at)
                })
            })
        {
            return Ok((Sample::Unavailable, false));
        }
        let Some((range, owner)) = state.raw.overlaps(at..end).next() else {
            return Ok((Sample::Unavailable, false));
        };
        if range != (at..end) {
            return Ok((Sample::Unavailable, false));
        }
        let slice = owner.0.cpu_slice(at, N as u64)?;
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
        if !release.receipt().completed().map_err(fault)? {
            return Ok((Sample::Wait(release.receipt().clone()), false));
        }
        let mut value = [0; N];
        // The device lock excludes admission between checking the exact raw
        // release and copying. Native CPU stores cannot pass the live guard.
        unsafe { slice.copy_host_raw(&mut value) }.map_err(fault)?;
        release.remember(slice.address(), &value)?;
        Ok((Sample::Value(value), false))
    }
}
