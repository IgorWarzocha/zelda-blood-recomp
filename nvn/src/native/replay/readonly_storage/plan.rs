//! Coverage algebra depends on interval count, never guest descriptor length.
use super::*;
use crate::native::asynchronous::InputGeometry;
use crate::native::replay::coverage;
use crate::native::virtual_pool::Span;
use std::ops::Range as Interval;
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
        for _ in 0..2 {
            let Some(geometry) = runtime.probe_input_geometry(range.address, range.size)? else {
                return Ok(None);
            };
            if let Some(plan) = self.queued_input_plan_in_geometry(runtime, range, &geometry)? {
                return Ok(Some((plan, geometry.single_witness())));
            }
        }
        Err(mapping_changed(range))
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
        let mut mapped = mapped;
        for _ in 0..2 {
            let geometry = runtime.input_geometry(range.address, range.size, mapped.take())?;
            if let Some(plan) = self.queued_input_plan_in_geometry(runtime, range, &geometry)? {
                return Ok(plan);
            }
        }
        Err(mapping_changed(range))
    }

    pub(in crate::native::replay) fn complete_queued_input_range(
        &self,
        runtime: &Runtime,
        range: Range,
        mut capture: impl FnMut(Range) -> Result<bool, Error>,
    ) -> Result<bool, Error> {
        let geometry = runtime.input_geometry(range.address, range.size, None)?;
        let observe = || self.queued_input_plan_in_geometry(runtime, range, &geometry);
        let first = match observe()? {
            Some(plan) => plan,
            None => self.queued_input_plan(runtime, range)?,
        };
        for missing in first.missing_cpu_ranges(range) {
            capture(missing)?;
        }
        // Even with no holes, ownership and packet validity need a fresh
        // observation. Only exact contiguous mapping geometry crosses the gap.
        let plan = if runtime.reuse_paired_input_geometry(range.address, range.size, &geometry)? {
            match observe()? {
                Some(plan) => plan,
                None => self.queued_input_plan(runtime, range)?,
            }
        } else {
            self.queued_input_plan(runtime, range)?
        };
        Ok(plan.gpu_fully_owned())
    }

    fn queued_input_plan_in_geometry(
        &self,
        runtime: &Runtime,
        range: Range,
        geometry: &InputGeometry,
    ) -> Result<Option<Plan>, Error> {
        let spans = geometry.spans();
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
        let Some(mut cpu) = runtime.captured_input_parts_mapped(geometry, &owners)? else {
            return Ok(None);
        };
        if owners.is_empty() && complete_cpu_coverage(&cpu, range.size) {
            // Immutable CPU coverage may span many adjacent original parts.
            // Keep the one selected vector and its exact sources as-is.
            return Ok(Some(Plan {
                copies: cpu,
                gpu: Vec::new(),
                owners,
            }));
        }
        // Retired output supplies only otherwise missing bytes. Unlike live
        // ownership it never masks an authoritative queued CPU capture, and
        // it cannot replace a newer still-pending native producer.
        let mut covered = merge_coverage(&owners, &cpu);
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
            cpu.sort_unstable_by_key(|part| part.output.start);
        }
        // Resident native bytes are a fallback source, NOT live ownership:
        // every captured CPU interval above keeps priority, including equal
        // values and captures without a cpu_changed claim.
        // Earlier sources already own covered bytes. Proving their resident
        // fallback again cannot contribute an input, even for a huge binding.
        if !matches!(covered.as_slice(), [r] if r.start == 0 && r.end == range.size) {
            let gaps = gaps::Gaps::new(spans, &covered)?;
            for pool in self.pools.overlapping(&gaps.spans) {
                let mut coverage = pool.shadow.resident_ranges(runtime, &gaps.spans)?;
                if let Some(cut) = &cut {
                    pool.shadow
                        .remember_packet_capture(runtime, cut, &gaps.spans, &coverage)?;
                    coverage.extend(pool.shadow.packet_capture_ranges(
                        runtime,
                        cut,
                        &gaps.spans,
                    )?);
                }
                gaps.append_original(&coverage, &mut owners)?;
            }
            union(&mut owners);
        }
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
        Ok(Some(Plan {
            copies: cpu,
            gpu,
            owners,
        }))
    }
}

fn mapping_changed(range: Range) -> Error {
    Error::Argument.context(format!(
        "GPU mapping changed repeatedly during queued input selection {:#x}+{:#x}",
        range.address, range.size,
    ))
}

fn complete_cpu_coverage(parts: &[CapturedInputPart], size: u64) -> bool {
    if size == 0 {
        return false;
    }
    let mut at = 0;
    for part in parts {
        if part.completed_gpu || part.output.start != at || part.output.end <= at {
            return false;
        }
        at = part.output.end;
    }
    at == size
}

fn merge_coverage(owners: &[Interval<u64>], cpu: &[CapturedInputPart]) -> Vec<Interval<u64>> {
    let mut covered: Vec<Interval<u64>> = Vec::new();
    let mut owners = owners.iter().peekable();
    let mut cpu = cpu.iter().map(|part| &part.output).peekable();
    loop {
        let next = match (owners.peek(), cpu.peek()) {
            (Some(owner), Some(part)) if part.start < owner.start => cpu.next(),
            (Some(_), _) => owners.next(),
            (None, _) => cpu.next(),
        };
        let Some(range) = next else { break };
        if let Some(last) = covered.last_mut()
            && range.start <= last.end
        {
            last.end = last.end.max(range.end);
        } else {
            covered.push(range.clone());
        }
    }
    covered
}
