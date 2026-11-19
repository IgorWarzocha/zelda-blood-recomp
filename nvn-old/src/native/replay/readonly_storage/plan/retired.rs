//! Source demand flows downward through the historical tiers, never upward.
use super::*;
use crate::native::DeviceSession;
use crate::native::asynchronous::PacketGpuInputs;

impl Executor {
    pub(super) fn select_retired_inputs(
        &self,
        runtime: &DeviceSession,
        range: Range,
        geometry: &InputGeometry,
        mut covered: Vec<Interval<u64>>,
        output: &mut Vec<CapturedInputPart>,
    ) -> Result<gaps::Gaps, Error> {
        let before = output.len();
        let spans = geometry.spans();
        let mut gaps = gaps::Gaps::new(spans, &covered)?;
        // Packet-original payloads may survive CPU changes that made the same
        // current shadow's ordinary source proof stale. Keep their order.
        let packet = runtime.captured_gpu_generation_inputs(range, geometry, &gaps.spans)?;
        let (packet, projected) = match packet {
            PacketGpuInputs::Gaps(parts) => (parts, true),
            PacketGpuInputs::Original(parts) => (parts, false),
        };
        if !packet.is_empty() {
            let mut claimed = coverage::Coverage::new(covered);
            for part in packet {
                if projected {
                    claim_projected(&gaps, &mut claimed, output, &part)?;
                } else {
                    claim(&mut claimed, output, &part, part.output.clone(), 0);
                }
            }
            covered = claimed.into_ranges();
            gaps = gaps::Gaps::new(spans, &covered)?;
        }

        let mut queried = 0;
        let mut requested = 0u64;
        // Keep the original physical/CPU-alias priority, even if excluding
        // covered spans would change which alias is first in that index.
        for pool in self.memory.pools.overlapping(spans) {
            if gaps.spans.is_empty() {
                break;
            }
            let completed = pool.shadow.completed_inputs(runtime, &gaps.spans)?;
            if queried == 0 {
                requested = gaps.spans.iter().map(|span| span.size).sum();
            }
            queried += 1;
            if completed.is_empty() {
                continue;
            }
            let mut claimed = coverage::Coverage::new(covered);
            for part in completed {
                claim_projected(&gaps, &mut claimed, output, &part)?;
            }
            covered = claimed.into_ranges();
            gaps = gaps::Gaps::new(spans, &covered)?;
        }
        if output.len() != before {
            output.sort_unstable_by_key(|part| part.output.start);
        }
        observe(range.size, requested, queried);
        Ok(gaps)
    }
}

fn claim_projected(
    gaps: &gaps::Gaps,
    claimed: &mut coverage::Coverage,
    output: &mut Vec<CapturedInputPart>,
    part: &CapturedInputPart,
) -> Result<(), Error> {
    gaps.project(&part.output, |original, delta| {
        claim(claimed, output, part, original, delta);
    })
}

fn claim(
    claimed: &mut coverage::Coverage,
    output: &mut Vec<CapturedInputPart>,
    part: &CapturedInputPart,
    original: Interval<u64>,
    delta: u64,
) {
    let start = original.start;
    claimed.claim(original, |range| {
        output.push(CapturedInputPart {
            offset: part.offset + (delta + range.start - start) as usize,
            output: range,
            bytes: part.bytes.clone(),
            cpu_changed: false,
            completed_gpu: true,
        });
    });
}

fn observe(original: u64, demand: u64, owners: u64) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static PLANS: AtomicU64 = AtomicU64::new(0);
    static ELIDED: AtomicU64 = AtomicU64::new(0);
    static OWNERS: AtomicU64 = AtomicU64::new(0);
    ELIDED.fetch_add(original - demand, Relaxed);
    OWNERS.fetch_add(owners, Relaxed);
    let plans = PLANS.fetch_add(1, Relaxed) + 1;
    if plans.is_power_of_two() {
        eprintln!(
            "nvn: demand-driven retired input plans={plans} unique_request_bytes_outside_retired_queries={} retired_owner_queries={}; ordered fallback over exact holes, not transfer bytes",
            ELIDED.load(Relaxed),
            OWNERS.load(Relaxed),
        );
    }
}
