//! Coverage algebra depends on interval count, never guest descriptor length.
use super::*;
use crate::native::DeviceSession;
use crate::native::asynchronous::InputGeometry;
use crate::native::replay::coverage;
use crate::native::virtual_pool::Span;
use std::ops::Range as Interval;
mod gaps;
mod retired;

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
        runtime: &DeviceSession,
        range: Range,
    ) -> Result<Option<Plan>, Error> {
        self.probe_queued_input_plan_with_witness(runtime, range)
            .map(|probe| probe.map(|(plan, _)| plan))
    }

    pub(in crate::native::replay) fn probe_queued_input_plan_with_witness(
        &self,
        runtime: &DeviceSession,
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
        runtime: &DeviceSession,
        range: Range,
    ) -> Result<Plan, Error> {
        self.queued_input_plan_prepared(runtime, range, None)
    }

    pub(in crate::native::replay) fn queued_input_plan_prepared(
        &self,
        runtime: &DeviceSession,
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
        runtime: &DeviceSession,
        range: Range,
        mut capture: impl FnMut(Range) -> Result<bool, Error>,
    ) -> Result<bool, Error> {
        let geometry = runtime.input_geometry(range.address, range.size, None)?;
        let observe = || self.queued_input_plan_in_geometry(runtime, range, &geometry);
        let first = match observe()? {
            Some(plan) => plan,
            None => self.queued_input_plan(runtime, range)?,
        };
        let missing = first.missing_cpu_ranges(range);
        if missing.is_empty() {
            // Nothing invoked capture. Use the already complete observation
            // rather than traversing all of its source tiers a second time.
            return Ok(first.gpu_fully_owned());
        }
        for missing in missing {
            capture(missing)?;
        }
        // Every actual capture attempt can alter source priority and layout.
        // Only exact contiguous mapping geometry crosses that boundary.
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
        runtime: &DeviceSession,
        range: Range,
        geometry: &InputGeometry,
    ) -> Result<Option<Plan>, Error> {
        let spans = geometry.spans();
        let cut = runtime.queued_native_input_cut()?;
        let mut owners = Vec::new();
        // Captures made after recording can still contain old canonical RAM.
        // Exact actual GPU-owned bytes override them, not an entire pool bit.
        self.memory.pools.ensure_healthy(runtime)?;
        for pool in self.memory.pools.overlapping(spans) {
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
        let covered = merge_coverage(&owners, &cpu);
        // Resident native bytes are a fallback source, NOT live ownership:
        // live owners, CPU inputs and exact completed payloads keep priority.
        if !matches!(covered.as_slice(), [r] if r.start == 0 && r.end == range.size) {
            let gaps = self.select_retired_inputs(runtime, range, geometry, covered, &mut cpu)?;
            for pool in self.memory.pools.overlapping(&gaps.spans) {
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
            // Retired and resident sources consumed this geometry rather than
            // remapping the same address independently during the fallback.
            if !runtime.input_geometry_current(geometry)? {
                return Ok(None);
            }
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
