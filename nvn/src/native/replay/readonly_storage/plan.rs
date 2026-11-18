//! Coverage algebra depends on interval count, never guest descriptor length.
use super::*;
use crate::native::virtual_pool::Span;
use std::ops::Range as Interval;
mod coverage;
mod gaps;

pub(in crate::native::replay) struct Plan {
    pub copies: Vec<CapturedInputPart>,
    pub gpu: Vec<Interval<u64>>,
    pub owners: Vec<Interval<u64>>,
}

fn union(ranges: &mut Vec<Interval<u64>>) {
    ranges.sort_unstable_by_key(|r| r.start);
    let mut kept = 0;
    for index in 0..ranges.len() {
        let range = ranges[index].clone();
        if kept != 0 && range.start <= ranges[kept - 1].end {
            ranges[kept - 1].end = ranges[kept - 1].end.max(range.end);
        } else {
            ranges[kept] = range;
            kept += 1;
        }
    }
    ranges.truncate(kept);
}

impl Plan {
    pub(in crate::native::replay) fn single_cpu_input(
        &self,
        size: u64,
    ) -> Option<&CapturedInputPart> {
        let [part] = self.copies.as_slice() else {
            return None;
        };
        (size != 0
            && self.gpu.is_empty()
            && self.owners.is_empty()
            && !part.completed_gpu
            && part.output == (0..size))
            .then_some(part)
    }

    pub(in crate::native::replay) fn gpu_fully_owned(&self) -> bool {
        self.gpu.iter().all(|gap| {
            let first = self.owners.partition_point(|owner| owner.end <= gap.start);
            self.owners
                .get(first)
                .is_some_and(|owner| owner.start <= gap.start && owner.end >= gap.end)
        })
    }
}

impl Plan {
    pub(in crate::native::replay) fn missing_cpu_ranges(&self, range: Range) -> Vec<Range> {
        let mut missing = Vec::new();
        for hole in &self.gpu {
            let mut at = hole.start;
            let first = self.owners.partition_point(|owner| owner.end <= hole.start);
            for owner in self.owners[first..]
                .iter()
                .take_while(|owner| owner.start < hole.end)
            {
                if owner.end <= at {
                    continue;
                }
                if at < owner.start {
                    missing.push(Range {
                        address: range.address + at,
                        size: owner.start.min(hole.end) - at,
                    });
                }
                at = at.max(owner.end).min(hole.end);
            }
            if at < hole.end {
                missing.push(Range {
                    address: range.address + at,
                    size: hole.end - at,
                });
            }
        }
        missing
    }
}

impl Executor {
    pub(in crate::native::replay) fn probe_queued_input_plan(
        &self,
        runtime: &Runtime,
        range: Range,
    ) -> Result<Option<Plan>, Error> {
        self.probe_queued_input_plan_with_witness(runtime, range)
            .map(|probe| probe.map(|(plan, _)| plan))
    }

    pub(in crate::native::replay) fn probe_queued_input_plan_with_witness(
        &self,
        runtime: &Runtime,
        range: Range,
    ) -> Result<Option<(Plan, Option<(u64, Span)>)>, Error> {
        let Some(geometry) = runtime.probe_input_geometry(range.address, range.size)? else {
            return Ok(None);
        };
        let plan = self.queued_input_plan_in_spans(runtime, range, geometry.spans(), || {
            runtime.captured_input_parts_mapped(&geometry)
        })?;
        Ok(Some((plan, geometry.single_witness())))
    }

    pub(in crate::native::replay) fn queued_input_plan(
        &self,
        runtime: &Runtime,
        range: Range,
    ) -> Result<Plan, Error> {
        self.queued_input_plan_prepared(runtime, range, None)
    }

    pub(in crate::native::replay) fn queued_input_plan_prepared(
        &self,
        runtime: &Runtime,
        range: Range,
        mapped: Option<(u64, Span)>,
    ) -> Result<Plan, Error> {
        let geometry = runtime.input_geometry(range.address, range.size, mapped)?;
        self.queued_input_plan_in_spans(runtime, range, geometry.spans(), || {
            runtime.captured_input_parts_mapped(&geometry)
        })
    }

    pub(in crate::native::replay) fn complete_queued_input_range(
        &self,
        runtime: &Runtime,
        range: Range,
        mut capture: impl FnMut(Range) -> Result<bool, Error>,
    ) -> Result<bool, Error> {
        let geometry = runtime.input_geometry(range.address, range.size, None)?;
        for missing in self
            .queued_input_plan_in_spans(runtime, range, geometry.spans(), || {
                runtime.captured_input_parts_mapped(&geometry)
            })?
            .missing_cpu_ranges(range)
        {
            capture(missing)?;
        }
        // Even with no holes, ownership and packet validity need a fresh
        // observation. Only exact contiguous mapping geometry crosses the gap.
        let plan = if runtime.reuse_paired_input_geometry(range.address, range.size, &geometry)? {
            self.queued_input_plan_in_spans(runtime, range, geometry.spans(), || {
                runtime.captured_input_parts_mapped(&geometry)
            })?
        } else {
            self.queued_input_plan(runtime, range)?
        };
        Ok(plan.gpu_fully_owned())
    }

    fn queued_input_plan_in_spans(
        &self,
        runtime: &Runtime,
        range: Range,
        spans: &[Span],
        captured_parts: impl FnOnce() -> Result<Vec<CapturedInputPart>, Error>,
    ) -> Result<Plan, Error> {
        let cut = runtime.queued_native_input_cut()?;
        let mut owners = Vec::new();
        // Captures made after recording can still contain old canonical RAM.
        // Exact actual GPU-owned bytes override them, not an entire pool bit.
        self.pools.ensure_healthy(runtime)?;
        for pool in self.pools.overlapping(spans) {
            let coverage = pool.shadow.owned_capture_ranges(spans)?;
            if let Some(cut) = &cut {
                pool.shadow
                    .remember_packet_capture(runtime, cut, spans, &coverage)?;
            }
            owners.extend(coverage);
        }
        union(&mut owners);
        // Completion holds the shadow state while publishing invalidations,
        // then retires its writer. Observe owners BEFORE packet validity, not
        // vice versa: a completed owner may remain conservatively included,
        // but a retired owner can never pair with its stale valid CPU capture.
        // No other thread records new GPU writers during this renderer loan.
        let captured = captured_parts()?;
        if owners.is_empty()
            && range.size != 0
            && let [part] = captured.as_slice()
            && !part.completed_gpu
            && part.output == (0..range.size)
        {
            // No live owner or uncovered byte remains for the fallback algebra.
            // Keep the freshly selected vector and immutable byte owner intact.
            return Ok(Plan {
                copies: captured,
                gpu: Vec::new(),
                owners,
            });
        }
        let mut cpu = Vec::new();
        for part in captured {
            if part.cpu_changed {
                // This exact immutable CPU delta was queued after the older
                // writer. A descriptor-sized ownership mask is not evidence
                // that an earlier GPU producer supersedes this new CPU input.
                cpu.push(part);
                continue;
            }
            let mut at = part.output.start;
            let mut append = |start: u64, end: u64| {
                if start < end {
                    cpu.push(CapturedInputPart {
                        output: start..end,
                        bytes: part.bytes.clone(),
                        offset: part.offset + (start - part.output.start) as usize,
                        cpu_changed: false,
                        completed_gpu: false,
                    });
                }
            };
            let first = owners.partition_point(|owner| owner.end <= part.output.start);
            for owner in owners[first..]
                .iter()
                .take_while(|owner| owner.start < part.output.end)
            {
                if owner.end <= at {
                    continue;
                }
                append(at, owner.start.min(part.output.end));
                at = at.max(owner.end).min(part.output.end);
            }
            append(at, part.output.end);
        }
        // Retired output supplies only otherwise missing bytes. Unlike live
        // ownership it never masks an authoritative queued CPU capture, and
        // it cannot replace a newer still-pending native producer.
        let mut covered = owners.clone();
        covered.extend(cpu.iter().map(|part| part.output.clone()));
        union(&mut covered);
        let mut completed = Vec::new();
        if !matches!(covered.as_slice(), [r] if r.start == 0 && r.end == range.size) {
            // These bytes were retained for THIS packet while their original
            // GPU producer was pending, before a later native CPU write could
            // invalidate ordinary current-source reuse. They grant no CPU
            // delta authority and cannot mask a newer live producer.
            completed.extend(runtime.captured_gpu_generation_inputs(range)?);
            for pool in self.pools.overlapping(spans) {
                completed.extend(pool.shadow.completed_inputs(runtime, spans)?);
            }
        }
        if !completed.is_empty() {
            // Completed candidates retain their original priority. Claim only
            // uncovered intervals without sorting the whole growing prefix
            // after every source fragment.
            let mut claimed = coverage::Coverage::new(covered);
            for part in completed {
                claimed.claim(part.output.clone(), |output| {
                    cpu.push(CapturedInputPart {
                        offset: part.offset + (output.start - part.output.start) as usize,
                        output,
                        bytes: part.bytes.clone(),
                        cpu_changed: false,
                        completed_gpu: true,
                    });
                });
            }
            covered = claimed.into_ranges();
        }
        cpu.sort_unstable_by_key(|part| part.output.start);
        // Resident native bytes are a fallback source, NOT live ownership:
        // every captured CPU interval above keeps priority, including equal
        // values and captures without a cpu_changed claim.
        // Earlier sources already own covered bytes. Proving their resident
        // fallback again cannot contribute an input, even for a huge binding.
        let gaps = gaps::Gaps::new(spans, &covered)?;
        for pool in self.pools.overlapping(&gaps.spans) {
            let mut coverage = pool.shadow.resident_ranges(runtime, &gaps.spans)?;
            if let Some(cut) = &cut {
                pool.shadow
                    .remember_packet_capture(runtime, cut, &gaps.spans, &coverage)?;
                coverage.extend(
                    pool.shadow
                        .packet_capture_ranges(runtime, cut, &gaps.spans)?,
                );
            }
            gaps.append_original(&coverage, &mut owners)?;
        }
        union(&mut owners);
        let mut gpu = Vec::new();
        let mut at = 0u64;
        for part in &cpu {
            if part.output.start < at || part.output.end > range.size {
                return Err(Error::Argument);
            }
            if at < part.output.start {
                gpu.push(at..part.output.start);
            }
            at = part.output.end;
        }
        if at < range.size {
            gpu.push(at..range.size);
        }
        Ok(Plan {
            copies: cpu,
            gpu,
            owners,
        })
    }
}
