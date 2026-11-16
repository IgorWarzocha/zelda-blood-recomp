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
        let mut missing = Vec::new();
        for part in inputs {
            let offset = base.checked_add(part.output.start).ok_or(Error::Argument)?;
            let range = self.range(offset, part.output.end - part.output.start)?;
            if !state.seeded_inputs.covers(
                &range,
                &part,
                state.input_generation,
                state.write_generation,
            ) {
                missing.push(part)
            }
        }
        Ok(missing)
    }

    pub(in crate::native::replay) fn seed_inputs(
        &self,
        inputs: &[(u64, CapturedInputPart)],
        scope: &InputScope,
    ) -> Result<(), Error> {
        let mut prepared = Vec::with_capacity(inputs.len());
        for (offset, part) in inputs {
            let range = self.range(*offset, part.output.end - part.output.start)?;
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
        state.seeded_inputs.remove(&cuts, false);
        let input_generation = state.input_generation;
        let write_generation = state.write_generation;
        for (range, part) in prepared {
            state.seeded_inputs.insert(Seed {
                range,
                bytes: part.bytes.clone().into(),
                offset: part.offset,
                input_generation,
                write_generation,
                authority: SeedAuthority::QueuedCopy,
            })?;
        }
        // Frozen publication seeds already live in their immutable tickets.
        // Only unclaimed metadata is replaced by this real body copy batch.
        Ok(())
    }
}
