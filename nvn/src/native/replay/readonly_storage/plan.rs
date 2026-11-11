//! Coverage algebra depends on interval count, never guest descriptor length.
use super::*;
use std::{ops::Range as Interval, sync::Arc};

pub(super) struct Plan {
    pub cpu: Vec<CapturedInputPart>,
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

    pub(super) fn same(&self, other: &Self) -> bool {
        self.gpu == other.gpu
            && self.owners == other.owners
            && self.cpu.len() == other.cpu.len()
            && self.cpu.iter().zip(&other.cpu).all(|(a, b)| {
                a.output == b.output && a.offset == b.offset && Arc::ptr_eq(&a.bytes, &b.bytes)
            })
    }
}

impl Executor {
    pub(super) fn queued_input_plan(&self, runtime: &Runtime, range: Range) -> Result<Plan, Error> {
        let captured = runtime.captured_input_parts(range.address, range.size)?;
        self.queued_input_plan_parts(runtime, range, captured)
    }

    pub(super) fn queued_input_plan_parts(
        &self,
        runtime: &Runtime,
        range: Range,
        captured: Vec<CapturedInputPart>,
    ) -> Result<Plan, Error> {
        let spans = runtime.gpu_spans(range.address, range.size)?;
        let mut owners = Vec::new();
        // Captures made after recording can still contain old canonical RAM.
        // Exact actual GPU-owned bytes override them, not an entire pool bit.
        for pool in self.pools.values() {
            owners.extend(pool.shadow.owned_capture_ranges(&spans)?);
        }
        union(&mut owners);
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
        Ok(Plan { cpu, gpu, owners })
    }
}
