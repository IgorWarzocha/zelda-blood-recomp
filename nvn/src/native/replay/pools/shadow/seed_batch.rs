//! Batch immutable input metadata without rescanning all previous byte seeds.
use super::*;
use crate::native::asynchronous::CapturedInputPart;

impl Shadow {
    pub(in crate::native::replay) fn unseeded_inputs(
        &self,
        base: u64,
        inputs: Vec<CapturedInputPart>,
    ) -> Result<Vec<CapturedInputPart>, Error> {
        let state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        if inputs.is_empty() {
            return Ok(inputs);
        }
        // Generations describe the actual body and GPU stores, independently
        // of submitted writer coalescing and older completion retirement.
        let mut prior = state
            .seeded_inputs
            .iter()
            .filter(|seed| {
                matches!(seed.authority, SeedAuthority::QueuedCopy)
                    && seed.input_generation == state.input_generation
                    && seed.write_generation == state.write_generation
            })
            .collect::<Vec<_>>();
        prior.sort_unstable_by_key(|seed| seed.range.start);
        let mut missing = Vec::new();
        for part in inputs {
            let offset = base.checked_add(part.output.start).ok_or(Error::Argument)?;
            let range = self.range(offset, part.output.end - part.output.start)?;
            let mut at = range.start;
            let start = prior.partition_point(|seed| seed.range.end <= at);
            for seed in &prior[start..] {
                if at == range.end || seed.range.start > at {
                    break;
                }
                if !Arc::ptr_eq(&seed.bytes, &part.bytes)
                    || seed.offset.checked_add(at - seed.range.start)
                        != part.offset.checked_add(at - range.start)
                {
                    break;
                }
                at = seed.range.end.min(range.end);
            }
            if at != range.end {
                missing.push(part)
            }
        }
        Ok(missing)
    }

    pub(in crate::native::replay) fn seed_inputs(
        &self,
        inputs: Vec<(u64, CapturedInputPart)>,
        scope: &InputScope,
    ) -> Result<(), Error> {
        let mut prepared = Vec::with_capacity(inputs.len());
        for (offset, part) in inputs {
            let range = self.range(offset, part.output.end - part.output.start)?;
            if part
                .offset
                .checked_add(range.len())
                .is_none_or(|end| end > part.bytes.len())
            {
                return Err(Error::Argument);
            }
            prepared.push((range, part));
        }
        prepared.sort_unstable_by_key(|(range, _)| range.start);
        if prepared
            .windows(2)
            .any(|pair| pair[0].0.end > pair[1].0.start)
        {
            return Err(Error::Argument);
        }
        let mut cuts = prepared.iter().map(|(range, _)| range.clone()).collect();
        union(&mut cuts);
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        state.queued_inputs.protect(scope, &cuts)?;
        state.copies.record(&cuts)?;
        self.note_source_change()?;
        Self::invalidate_resident(&mut state, &cuts);
        let mut retained = Vec::new();
        for old in std::mem::take(&mut state.seeded_inputs) {
            if matches!(old.authority, SeedAuthority::ImageProducer(_)) {
                retained.push(old);
                continue;
            }
            for range in super::publication::uncovered(old.range.clone(), &cuts) {
                retained.push(old.slice(range.start, range.end));
            }
        }
        let input_generation = state.input_generation;
        let write_generation = state.write_generation;
        retained.extend(prepared.into_iter().map(|(range, part)| Seed {
            range,
            bytes: part.bytes,
            offset: part.offset,
            input_generation,
            write_generation,
            authority: SeedAuthority::QueuedCopy,
        }));
        // Frozen publication seeds already live in their immutable tickets.
        // Only unclaimed metadata is replaced by this real body copy batch.
        state.seeded_inputs = retained;
        Ok(())
    }
}
