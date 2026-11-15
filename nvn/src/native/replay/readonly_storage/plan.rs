//! Coverage algebra depends on interval count, never guest descriptor length.
use super::*;
use std::ops::Range as Interval;
mod gaps;

pub(super) struct Plan {
    pub copies: Vec<CapturedInputPart>,
    pub gpu: Vec<Interval<u64>>,
    pub owners: Vec<Interval<u64>>,
}

fn union(ranges: &mut Vec<Interval<u64>>) {
    ranges.sort_unstable_by_key(|r| r.start);
    let mut merged: Vec<Interval<u64>> = Vec::with_capacity(ranges.len());
    for range in ranges.drain(..) {
        if let Some(last) = merged.last_mut() {
            if range.start <= last.end {
                last.end = last.end.max(range.end);
                continue;
            }
        }
        merged.push(range);
    }
    *ranges = merged;
}

impl Plan {
    pub(super) fn gpu_fully_owned(&self) -> bool {
        self.gpu.iter().all(|g| {
            self.owners
                .iter()
                .any(|o| o.start <= g.start && o.end >= g.end)
        })
    }
}

impl Executor {
    pub(in crate::native::replay) fn queued_missing_cpu_ranges(
        &self,
        runtime: &Runtime,
        range: Range,
    ) -> Result<Vec<Range>, Error> {
        let plan = self.queued_input_plan(runtime, range)?;
        let mut missing = Vec::new();
        for hole in plan.gpu {
            let mut at = hole.start;
            for owner in plan.owners.iter().filter(|owner| owner.start < hole.end) {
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
        Ok(missing)
    }

    pub(super) fn queued_input_plan(&self, runtime: &Runtime, range: Range) -> Result<Plan, Error> {
        let spans = runtime.gpu_spans(range.address, range.size)?;
        let cut = runtime.queued_native_input_cut()?;
        let mut owners = Vec::new();
        // Captures made after recording can still contain old canonical RAM.
        // Exact actual GPU-owned bytes override them, not an entire pool bit.
        self.pools.ensure_healthy(runtime)?;
        for pool in self.pools.overlapping(&spans) {
            let coverage = pool.shadow.owned_capture_ranges(&spans)?;
            if let Some(cut) = &cut {
                pool.shadow
                    .remember_packet_capture(runtime, cut, &spans, &coverage)?;
            }
            owners.extend(coverage);
        }
        union(&mut owners);
        // Completion holds the shadow state while publishing invalidations,
        // then retires its writer. Observe owners BEFORE packet validity, not
        // vice versa: a completed owner may remain conservatively included,
        // but a retired owner can never pair with its stale valid CPU capture.
        // No other thread records new GPU writers during this renderer loan.
        let captured = runtime.captured_input_parts(range.address, range.size)?;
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
            for owner in owners.iter().filter(|o| o.start < part.output.end) {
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
            for pool in self.pools.overlapping(&spans) {
                completed.extend(pool.shadow.completed_inputs(runtime, &spans)?);
            }
        }
        for part in completed {
            let mut at = part.output.start;
            let mut pieces = Vec::new();
            for cut in covered.iter().filter(|cut| cut.start < part.output.end) {
                if cut.end <= at {
                    continue;
                }
                if at < cut.start {
                    pieces.push(at..cut.start.min(part.output.end));
                }
                at = at.max(cut.end).min(part.output.end);
            }
            if at < part.output.end {
                pieces.push(at..part.output.end);
            }
            for output in pieces {
                cpu.push(CapturedInputPart {
                    offset: part.offset + (output.start - part.output.start) as usize,
                    output: output.clone(),
                    bytes: part.bytes.clone(),
                    cpu_changed: false,
                    completed_gpu: true,
                });
                covered.push(output);
            }
            union(&mut covered);
        }
        cpu.sort_unstable_by_key(|part| part.output.start);
        // Resident native bytes are a fallback source, NOT live ownership:
        // every captured CPU interval above keeps priority, including equal
        // values and captures without a cpu_changed claim.
        // Earlier sources already own covered bytes. Proving their resident
        // fallback again cannot contribute an input, even for a huge binding.
        let gaps = gaps::Gaps::new(&spans, &covered)?;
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
