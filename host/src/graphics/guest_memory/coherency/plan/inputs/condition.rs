//! The classifier already joined these exact words to live CPU-backed pools.
//! Acquire only the holes that precede the native comparison in this prefix.
use super::*;

impl Resources {
    pub(in crate::graphics::guest_memory::coherency::plan) fn capture_condition_words(
        &mut self,
        device: &nvn::Device,
        space: &SharedSpace,
        preparation: &mut IssuePreparation,
        words: &DeviceWords,
        condition: &mut nvn::RenderCondition,
    ) -> Result<(), BootFault> {
        let pending = &mut preparation.inputs;
        let trace = input_trace::active().then(|| {
            input_trace::Plan::condition(
                words,
                condition.body().source_lifetime_key().0,
                self.pools.descriptor_map_revision(),
            )
        });
        let mut staged = trace.as_ref().map(|trace| {
            let mut staged = Staging::new(device);
            staged.trace_plan = Some(trace);
            staged
                .trace_rows
                .lineage
                .observe_condition(&trace.lineage, condition.body());
            staged
        });

        // Use the same canonical CPU order and union as a raw input plan.
        // Two virtual operands can select the same bytes or adjacent ranges.
        let mut words = words.reads();
        let mut reads =
            std::array::from_fn::<_, 2, _>(|_| words.next().map(predicate::CpuWord::cpu_span));
        reads.sort_unstable_by_key(|row| {
            row.as_ref().map(|(pool, range)| (pool.serial, range.start))
        });
        if let [Some((first, a)), Some((second, b))] = &mut reads
            && first.serial == second.serial
            && a.end >= b.start
        {
            a.end = a.end.max(b.end);
            reads[1] = None;
        }
        let ordered = || reads.iter().flatten().map(|(pool, range)| (*pool, range));
        let mut holes = Vec::new();
        {
            let state = self.coherence.authority.lock()?;
            let images = ImageWrites::default();
            state.check_planes(ordered(), &[], &images)?;
            planes::check(&pending.raw, &pending.images, None, ordered(), &[], &images)?;
            for (pool, range) in ordered() {
                if !pool.is_live() {
                    return Err(fault(("retired predicate input pool", pool.serial)));
                }
                if staged.is_none() && pending.blocked.covers(range, &()) {
                    continue;
                }
                let gaps = state.raw.gaps(range.clone());
                if let Some(staged) = &mut staged {
                    capture::trace_exclusions(
                        staged,
                        pool,
                        range.clone(),
                        &gaps,
                        input_trace::Origin::AcceptedRawGpu,
                    );
                }
                for gap in gaps {
                    let missing = pending.gaps(gap.clone());
                    if let Some(staged) = &mut staged {
                        capture::trace_exclusions(
                            staged,
                            pool,
                            gap,
                            &missing,
                            input_trace::Origin::PendingGpu,
                        );
                    }
                    holes.extend(missing.into_iter().map(|range| (pool, range)));
                }
            }
        }
        if !holes.is_empty() {
            let staged = staged.get_or_insert_with(|| Staging::new(device));
            let mut memory = locked_space(space)?;
            let mut observation = memory.cpu_write_observation();
            for (pool, range) in holes {
                self.coherence.capture_gap(
                    &mut memory,
                    pool,
                    range,
                    false,
                    &mut observation,
                    staged,
                    Some(pending),
                )?;
            }
        }
        if let Some(mut staged) = staged {
            if trace.is_some() {
                staged
                    .trace_rows
                    .identify(|caller| condition.mapping_identity(caller));
                pending
                    .trace
                    .admit(std::mem::take(&mut staged.trace_rows), false);
            }
            pending.copied += staged.copied();
            pending.reused += staged.reused_bytes;
            pending.copies += staged.runs.len();
            pending.direct += staged.direct_bytes;
            if let Some(seed) = self.coherence.seed(device, space, staged)? {
                condition
                    .seed_operands(device, &seed.ranges)
                    .map_err(fault)?;
                preparation
                    .aliases
                    .as_mut()
                    .unwrap()
                    .seed(&mut self.aliases, &seed.physical);
                pending.admit_physical_seed(seed);
            }
        }
        Ok(())
    }
}
