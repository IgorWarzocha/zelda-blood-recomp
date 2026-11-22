//! Qualify retained audio operand bounds without waiting under SharedSpace.

use memory::{AddressSpace, CpuGuard, GuestAddr, PAGE_SIZE};

use crate::Error;

impl super::GuestMemory {
    pub(crate) fn admit(&self, ranges: &[(u64, u64)], writes: bool) -> Result<(), Error> {
        if ranges.is_empty() {
            return Ok(());
        }
        let Some(visibility) = &self.visibility else {
            return Ok(());
        };
        let mut wanted = Vec::new();
        {
            let space = self
                .space
                .lock()
                .map_err(|_| Error::Rejected("guest memory lock poisoned"))?;
            let Some(guard) = space.cpu_guard() else {
                return Ok(());
            };
            for &(address, bytes) in ranges {
                if bytes != 0 && address.checked_add(bytes).is_some() {
                    qualify(&space, &guard, address, bytes, writes, &mut wanted);
                }
            }
        }
        if wanted.is_empty() {
            return Ok(());
        }
        // The process callback performs canonical begin/finish publication. No
        // renderer, decoder, or address-space owner is held at this boundary.
        visibility(&wanted, writes)
    }
}

fn qualify(
    space: &AddressSpace,
    guard: &CpuGuard,
    address: u64,
    bytes: u64,
    writes: bool,
    out: &mut Vec<(u64, u64)>,
) {
    if !guard.overlaps(address, bytes) {
        return;
    }
    let permitted = if writes {
        space.writable(GuestAddr::new(address), bytes)
    } else {
        space.readable(GuestAddr::new(address), bytes)
    };
    if permitted {
        out.push((address, bytes));
        return;
    }
    // A queued buffer may include an unavailable suffix that this tick never
    // reads. Keep permitted guarded pieces visible without rejecting its
    // declaration early or walking every page of a large unguarded interval.
    let end = address + bytes;
    let first = address / PAGE_SIZE;
    let last = (end - 1) / PAGE_SIZE;
    if first == last {
        return;
    }
    let middle = (first + (last - first + 1) / 2) * PAGE_SIZE;
    qualify(space, guard, address, middle - address, writes, out);
    qualify(space, guard, middle, end - middle, writes, out);
}
