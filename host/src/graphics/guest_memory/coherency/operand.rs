//! Read a GPU-owned SDK operand without admitting its page to the guest CPU.
use super::*;

pub(in crate::graphics) enum Sample<const N: usize> {
    Value([u8; N]),
    Wait(nvn::Submission),
    Unavailable,
}

impl Resources {
    pub(in crate::graphics) fn sample_raw<const N: usize>(
        &self,
        mem: &memory::AddressSpace,
        at: u64,
    ) -> Result<Sample<N>, BootFault> {
        let Some(end) = at.checked_add(N as u64) else {
            return Ok(Sample::Unavailable);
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
            return Ok(Sample::Unavailable);
        }
        let Some((range, owner)) = state.raw.overlaps(at..end).next() else {
            return Ok(Sample::Unavailable);
        };
        if range != (at..end) || !owner.0.has_mapped_raw() {
            return Ok(Sample::Unavailable);
        }
        let slice = owner.0.cpu_slice(at, N as u64)?;
        let Some(release) = self
            .aliases
            .host_release(slice.address()..slice.address() + slice.size())
        else {
            return Ok(Sample::Unavailable);
        };
        let version = &state
            .versions
            .at(page)
            .ok_or_else(|| fault("missing guarded operand receipt"))?
            .0;
        if !version.completed().map_err(fault)? {
            return Ok(Sample::Wait(version.clone()));
        }
        if version.value() != release.value() && !release.completed().map_err(fault)? {
            return Ok(Sample::Wait(release));
        }
        let mut value = [0; N];
        // The device lock excludes admission between checking the exact raw
        // release and copying. Native CPU stores cannot pass the live guard.
        unsafe { slice.copy_host_raw(&mut value) }.map_err(fault)?;
        Ok(Sample::Value(value))
    }
}
