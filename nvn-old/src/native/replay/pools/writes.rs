//! Actual recorded writers retain one exact mutation batch per native owner.
use super::*;
use crate::native::DeviceSession;

impl Executor {
    /// Keep GPU output resident. A real CPU/guest-release boundary freezes one
    /// immutable snapshot of the coalesced final version, not one per operation.
    pub(in crate::native::replay) fn record_buffer_writes(
        &mut self,
        runtime: &DeviceSession,
        ranges: &[(u64, u64, u64)],
    ) -> Result<(), Error> {
        self.memory.pools.ensure_healthy(runtime)?;
        let mut owners = std::collections::HashMap::<u64, Vec<std::ops::Range<usize>>>::new();
        for &(id, offset, size) in ranges {
            if size == 0 {
                continue;
            }
            let pool = self.memory.pools.by_id(id).ok_or(Error::Object(id))?;
            let end = offset
                .checked_add(size)
                .filter(|end| *end <= pool.shadow.span.size)
                .ok_or(Error::Argument)?;
            owners.entry(id).or_default().push(
                usize::try_from(offset).map_err(|_| Error::Argument)?
                    ..usize::try_from(end).map_err(|_| Error::Argument)?,
            );
        }
        if ranges.is_empty() {
            return Ok(());
        }
        let recorded = self.gpu.recorded().ok_or(Error::Argument)?;
        let epoch = runtime.active_replay_epoch()?;
        let producer = self.producer_fact(runtime);
        let cut = runtime.queued_native_input_cut()?;
        for (id, mut spans) in owners {
            let pool = self.memory.pools.by_id(id).ok_or(Error::Object(id))?;
            shadow::union(&mut spans);
            let invalidated: Vec<_> = spans
                .iter()
                .map(|range| (range.start as u64, range.len() as u64))
                .collect();
            let ranges: Vec<_> = invalidated
                .iter()
                .map(|&(offset, size)| offset..offset + size)
                .collect();
            let carried = match &cut {
                Some(cut) => pool.shadow.packet_source_ranges(runtime, cut, &ranges)?,
                None => Vec::new(),
            };
            runtime.invalidate_gpu_uniform_ranges(
                pool.shadow.span.serial,
                &invalidated,
                producer.clone(),
            )?;
            if let Some(cut) = &cut {
                // A recorded shader may change its known inputs. Carry only
                // intersections authorised BEFORE that native mutation. A
                // write declaration cannot manufacture missing input coverage.
                pool.shadow
                    .remember_packet_sources(runtime, cut, &carried)?;
            }
            let mut armed = 0;
            let mut failure = None;
            for range in &spans {
                let mut guarded = pool.shadow.span;
                guarded.cpu_address = guarded.cpu_address.map(|base| base + range.start as u64);
                guarded.offset = range.start as u64;
                guarded.size = range.len() as u64;
                if let Err(error) = runtime.arm_native_gpu_span(guarded) {
                    failure = Some(error);
                    break;
                }
                armed += 1;
            }
            // Invalidation still precedes new writer authority. A later guard
            // may suspend after a physical copy was recorded: preserve exactly
            // the successful prefix before returning that error. Registration
            // failure takes precedence, as it did in the per-range path.
            pool.shadow
                .record_writers(&spans[..armed], recorded, epoch)?;
            if let Some(error) = failure {
                return Err(error);
            }
        }
        Ok(())
    }
}
