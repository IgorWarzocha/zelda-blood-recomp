//! Exact capture authority includes owners retained beyond canonical epochs.
use super::*;
use crate::native::replay::pools::BufferOwner;

enum SourceAuthority {
    CurrentCanonical,
    RetainedGeneration,
}

impl Coordinator {
    /// Copy weak owner identities, releasing the ledger before any Shadow
    /// query: publication can acquire this coordinator while holding a Shadow.
    pub(in crate::native::asynchronous) fn buffer_owner_snapshot(
        &self,
    ) -> Result<Vec<BufferOwner>, Error> {
        Ok(self.buffer_owners.lock().map_err(|_| poisoned())?.clone())
    }
}

impl Runtime {
    pub(in crate::native::asynchronous) fn cpu_access_has_buffer_owners(
        &self,
        access: &CpuAccess,
    ) -> Result<bool, Error> {
        let ranges = self
            .cpu_access_ranges(access)?
            .into_iter()
            .map(|(start, size)| {
                start
                    .checked_add(size)
                    .map(|end| (start, end))
                    .ok_or(Error::Argument)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let owners = self.asynchronous.writers.buffer_owner_snapshot()?;
        for owner in owners {
            if owner.owns_cpu_ranges(&ranges)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(in crate::native::asynchronous) fn captured_gpu_cpu_ownership(
        &self,
    ) -> Result<Vec<(u64, u64)>, Error> {
        let mut ranges = Vec::new();
        {
            let state = self.asynchronous.writers.lock()?;
            state.healthy()?;
            state.destinations.extend_ranges(&mut ranges);
            state.publications.extend_cpu_ranges(&mut ranges);
            ranges.extend(state.resident_textures.values().copied());
        }
        // Shadow completion can publish through the coordinator. Snapshot its
        // identities first, then consult real retained owners without that lock.
        let owners = self.asynchronous.writers.buffer_owner_snapshot()?;
        for owner in owners {
            ranges.extend(owner.cpu_ranges()?);
        }
        ranges.sort_unstable();
        let mut merged: Vec<(u64, u64)> = Vec::new();
        for (start, end) in ranges {
            if let Some(last) = merged.last_mut().filter(|last| start <= last.1) {
                last.1 = last.1.max(end);
            } else if start < end {
                merged.push((start, end));
            }
        }
        Ok(merged)
    }

    pub(in crate::native) fn register_buffer_owner(&self, owner: BufferOwner) -> Result<(), Error> {
        let mut owners = self
            .asynchronous
            .writers
            .buffer_owners
            .lock()
            .map_err(|_| poisoned())?;
        owners.retain(BufferOwner::alive);
        owners.push(owner);
        Ok(())
    }

    pub(in crate::native::asynchronous) fn pointer_capture_cpu_owned(
        &self,
        spans: &[Span],
    ) -> Result<bool, Error> {
        self.cpu_source_owned(spans, SourceAuthority::CurrentCanonical)
    }

    pub(in crate::native::asynchronous) fn retained_generation_cpu_owned(
        &self,
        spans: &[Span],
    ) -> Result<bool, Error> {
        self.cpu_source_owned(spans, SourceAuthority::RetainedGeneration)
    }

    fn cpu_source_owned(&self, spans: &[Span], authority: SourceAuthority) -> Result<bool, Error> {
        let ranges: Vec<_> = spans
            .iter()
            .filter_map(|span| {
                span.cpu_address
                    .map(|base| (base, base.saturating_add(span.size)))
            })
            .collect();
        {
            let state = self.asynchronous.writers.lock()?;
            state.healthy()?;
            let pending = match authority {
                SourceAuthority::CurrentCanonical => &state.intervals,
                // Historical bytes need no guest PTE access. Exclude actual
                // semantic GPU destinations, not unrelated bytes on their page.
                SourceAuthority::RetainedGeneration => &state.destinations,
            };
            if pending.latest(ranges.iter().copied(), None).is_some()
                || state
                    .publications
                    .latest(ranges.iter().copied(), None)
                    .is_some()
                || state
                    .resident_textures
                    .values()
                    .any(|&image| ranges.iter().any(|&range| overlaps(range, image)))
            {
                return Ok(false);
            }
        }
        // Shadow publication can acquire coordinator metadata. Never hold
        // either coordinator lock while consulting its retained owners.
        let owners = self.asynchronous.writers.buffer_owner_snapshot()?;
        for owner in owners {
            if owner.owns(spans)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
