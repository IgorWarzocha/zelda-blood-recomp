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

    pub(in crate::native::asynchronous) fn captured_gpu_metadata_ownership(
        &self,
    ) -> Result<Vec<(u64, u64)>, Error> {
        let mut ranges = Vec::new();
        {
            let state = self.asynchronous.writers.lock()?;
            state.healthy()?;
            // Destination reservations include the active loan's future
            // commands. They grant CPU exclusion, not a recorded GPU value:
            // punching them out here leaves no CPU history and no real Shadow
            // generation to subscribe to. Exclude actual producers only.
            ranges.extend(state.counter_producers.iter().flat_map(|(_, spans)| {
                spans
                    .iter()
                    .filter_map(|span| span.cpu_address.map(|base| (base, base + span.size)))
            }));
            state.publications.extend_cpu_ranges(&mut ranges);
            state.resident_textures.extend_ranges(&mut ranges);
        }
        // Buffer exclusions join their own atomic Shadow generation cut, not
        // a later owner walk which can discover unsubscribed newer writers.
        Ok(ranges)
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
            let reserved = match authority {
                SourceAuthority::CurrentCanonical => state
                    .intervals
                    .latest(ranges.iter().copied(), None)
                    .is_some(),
                // The original generation owns these nonfaulting historical
                // reads. In particular, this consumer's future write cannot
                // forbid its own input. Actual producers are checked below;
                // checkpoint replay still applies every recorded mutation.
                SourceAuthority::RetainedGeneration => false,
            };
            let counter = matches!(authority, SourceAuthority::RetainedGeneration)
                && state.counter_producers.iter().any(|(_, producers)| {
                    producers.iter().any(|span| {
                        span.cpu_address.is_some_and(|base| {
                            ranges
                                .iter()
                                .any(|&range| overlaps(range, (base, base + span.size)))
                        })
                    })
                });
            if reserved
                || counter
                || state
                    .publications
                    .latest(ranges.iter().copied(), None)
                    .is_some()
                || state
                    .resident_textures
                    .latest(ranges.iter().copied(), None)
                    .is_some()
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
