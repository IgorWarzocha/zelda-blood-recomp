//! A native view transfer retains the producer's original conflict witness.
use super::*;

impl Shadow {
    pub(in crate::native::replay) fn inherit_image_producer(
        &self,
        span: Span,
        bytes: Arc<Vec<u8>>,
        gpu_baseline: Arc<Vec<u8>>,
        serial: u64,
        generation: u64,
        original_proof: Option<::memory::CpuWriteStamp>,
        coverage: &[Range<usize>],
    ) -> Result<(), Error> {
        if span.serial != self.span.serial
            || span.storage_size != self.span.storage_size
            || span.cpu_address
                != self
                    .span
                    .cpu_address
                    .map(|base| base.checked_add(span.offset).ok_or(Error::Argument))
                    .transpose()?
            || span.size != bytes.len() as u64
            || bytes.len() != gpu_baseline.len()
            || span.cpu_address.is_some() && original_proof.is_none()
        {
            return Err(Error::Argument.context("image producer baseline backing/proof"));
        }
        self.range(span.offset, span.size)?;
        let mut ranges = Vec::with_capacity(coverage.len());
        let mut end = 0;
        for part in coverage {
            if part.start < end || part.start >= part.end || part.end > bytes.len() {
                return Err(Error::Argument.context("image producer baseline coverage"));
            }
            end = part.end;
            ranges.push(
                self.range(
                    span.offset
                        .checked_add(part.start as u64)
                        .ok_or(Error::Argument)?,
                    part.len() as u64,
                )?,
            );
        }
        let authority = Arc::new(ProducerAuthority {
            serial,
            generation,
            gpu_baseline,
        });
        if let BackingLease::Guest { memory, .. } = &self.backing {
            let mut memory = memory.lock().map_err(|_| Error::Argument)?;
            if !memory.cpu_guard().is_some_and(|guard| guard.is_active())
                || !memory
                    .cpu_write_unchanged(original_proof.as_ref().ok_or(Error::Argument)?)
                    .map_err(|_| Error::Argument)?
            {
                return Err(Error::ConcurrentWrite {
                    address: span.cpu_address.ok_or(Error::Argument)?,
                    size: bytes.len(),
                }
                .context("image producer CPU ownership transfer"));
            }
        }
        // The source proof is consumed at this guarded handoff. Destination
        // page proofs then own publication, including their checked post-store
        // renewal; an obsolete whole-image stamp must not reject our own first
        // partial publication when a later piece of this transfer completes.
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        // The real body copy supersedes earlier unclaimed input copies. Frozen
        // publications own separate immutable seeds and must remain untouched.
        Self::remove_input_ranges(&mut state, &ranges);
        for (range, part) in ranges.iter().zip(coverage) {
            let seed = Seed {
                range: range.clone(),
                bytes: bytes.clone(),
                offset: part.start,
                input_generation: state.input_generation,
                write_generation: state.write_generation,
                authority: SeedAuthority::ImageProducer(authority.clone()),
            };
            state.seeded_inputs.insert(seed)?;
        }
        // Source pixels arrive in the body, after this prefix's CPU prologue.
        state.gpu_inputs.extend(ranges);
        Ok(())
    }

    pub(super) fn remove_input_ranges(state: &mut State, ranges: &[Range<usize>]) {
        Self::invalidate_resident(state, ranges);
        state.seeded_inputs.remove(ranges, true);
    }

    /// Canonical comparison bytes, not the unpublished native GPU output.
    pub(in crate::native::replay) fn transfer_baseline(
        &self,
        offset: u64,
        mut canonical: Arc<Vec<u8>>,
    ) -> Result<(Arc<Vec<u8>>, Arc<Vec<u8>>), Error> {
        let range = self.range(offset, canonical.len() as u64)?;
        let mut gpu = None;
        let state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        // Unowned bytes retain their actual canonical capture. Native writers
        // transfer their own original witness instead of acknowledging a newer
        // independent canonical producer merely because we changed view type.
        let mut owned: Vec<_> = state
            .writers
            .iter()
            .filter_map(|writer| {
                let lo = writer.range.start.max(range.start);
                let hi = writer.range.end.min(range.end);
                (lo < hi).then_some(lo..hi)
            })
            .collect();
        union(&mut owned);
        for part in &owned {
            let mut lo = part.start;
            while lo < part.end {
                let page = self.page_start(lo);
                let Some(baseline) = state.pages.get(&page) else {
                    let end = page + ::memory::PAGE_SIZE as usize
                        - (self.span.cpu_address.unwrap_or(0) as usize + page)
                            % ::memory::PAGE_SIZE as usize;
                    let hi = part.end.min(end);
                    if state.writers.iter().any(|writer| {
                        (writer.sealed || writer.submitted)
                            && writer.range.start < hi
                            && lo < writer.range.end
                    }) {
                        return Err(Error::Argument.context("sealed producer lost its baseline"));
                    }
                    // This body's initial prologue has not run yet. Its
                    // original canonical input is the guarded capture above;
                    // pending body copies are overlaid below, in recorded order.
                    lo = hi;
                    continue;
                };
                let hi = part.end.min(page + baseline.canonical.len());
                if lo == hi {
                    return Err(Error::Argument);
                }
                let destination = lo - range.start..hi - range.start;
                let witness = &baseline.canonical[lo - page..hi - page];
                if canonical[destination.clone()] != *witness {
                    Arc::make_mut(&mut canonical)[destination].copy_from_slice(witness);
                }
                project_gpu(
                    &canonical,
                    &mut gpu,
                    lo - range.start..hi - range.start,
                    &baseline.gpu[lo - page..hi - page],
                );
                lo = hi;
            }
        }
        for seed in state.seeded_inputs.iter() {
            if seed.range.start >= range.end || range.start >= seed.range.end {
                continue;
            }
            let SeedAuthority::ImageProducer(source) = &seed.authority else {
                // Queued CPU input copies also supply unowned texels of the
                // view. They change G, not E, even without a buffer writer.
                let lo = range.start.max(seed.range.start);
                let hi = range.end.min(seed.range.end);
                let start = seed.offset + lo - seed.range.start;
                project_gpu(
                    &canonical,
                    &mut gpu,
                    lo - range.start..hi - range.start,
                    &seed.bytes[start..start + hi - lo],
                );
                continue;
            };
            let first = owned.partition_point(|part| part.end <= seed.range.start);
            for part in owned[first..]
                .iter()
                .take_while(|part| part.start < seed.range.end)
            {
                let lo = part.start.max(seed.range.start);
                let hi = part.end.min(seed.range.end);
                if lo < hi {
                    let start = seed.offset + lo - seed.range.start;
                    let destination = lo - range.start..hi - range.start;
                    let witness = &seed.bytes[start..start + hi - lo];
                    if canonical[destination.clone()] != *witness {
                        Arc::make_mut(&mut canonical)[destination].copy_from_slice(witness);
                    }
                    project_gpu(
                        &canonical,
                        &mut gpu,
                        lo - range.start..hi - range.start,
                        &source.gpu_baseline[start..start + hi - lo],
                    );
                }
            }
        }
        let gpu = match gpu {
            Some(gpu) if gpu.as_slice() != canonical.as_slice() => Arc::new(gpu),
            _ => canonical.clone(),
        };
        Ok((canonical, gpu))
    }
}

/// Equal E/G is the ordinary physical-source case. Allocate a second image
/// only when a real input copy makes the GPU comparison diverge from E.
fn project_gpu(canonical: &[u8], gpu: &mut Option<Vec<u8>>, range: Range<usize>, bytes: &[u8]) {
    if gpu.is_some() || canonical[range.clone()] != *bytes {
        gpu.get_or_insert_with(|| canonical.to_vec())[range].copy_from_slice(bytes);
    }
}
