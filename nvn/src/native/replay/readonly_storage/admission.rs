//! Admission closes concrete GPU dependencies, not a bounded metadata retry.
use super::*;
use std::ops::Range as Interval;

type Binding = (u64, u64, u64);
type Prepared = (Interval<u64>, Binding);

impl Executor {
    pub(super) fn admit_queued_sources(
        &mut self,
        runtime: &Runtime,
        range: Range,
        mut plan: Plan,
    ) -> Result<(Plan, Vec<Prepared>), Error> {
        let mut prepared: Vec<Prepared> = Vec::new();
        loop {
            let missing = uncovered(&plan.gpu, &prepared);
            if missing.is_empty() {
                break;
            }
            for output in missing {
                // Resolving a real consumer may publish historical image or
                // buffer aliases. Dependency errors propagate to the existing
                // replay cursor/prefix boundary before any composition records.
                let binding = self.range(
                    runtime,
                    Range {
                        address: range
                            .address
                            .checked_add(output.start)
                            .ok_or(Error::Argument)?,
                        size: output.end - output.start,
                    },
                )?;
                if binding.2 != output.end - output.start {
                    return Err(Error::Argument);
                }
                prepared.push((output, binding));
            }
            prepared.sort_unstable_by_key(|p| p.0.start);
            // Each iteration resolves previously uncovered bytes. Prepared
            // bindings stay valid through this operation, even if a pending
            // owner completes. Unlike plan equality, dependency coverage is
            // monotonic and cannot oscillate with completion-worker progress.
            plan = self.queued_input_plan(runtime, range)?;
        }

        let mut sources = Vec::new();
        for output in &plan.gpu {
            let first = prepared.partition_point(|(coverage, _)| coverage.end <= output.start);
            for (coverage, binding) in prepared[first..]
                .iter()
                .take_while(|(coverage, _)| coverage.start < output.end)
            {
                let lo = output.start.max(coverage.start);
                let hi = output.end.min(coverage.end);
                if lo < hi {
                    sources.push((
                        lo..hi,
                        (
                            binding.0,
                            binding
                                .1
                                .checked_add(lo - coverage.start)
                                .ok_or(Error::Argument)?,
                            hi - lo,
                        ),
                    ));
                }
            }
        }
        Ok((plan, sources))
    }
}

/// Both unions are sorted; retained source bindings need not be re-resolved
/// when a later plan partitions or shrinks the same GPU-owned byte interval.
fn uncovered(wanted: &[Interval<u64>], prepared: &[Prepared]) -> Vec<Interval<u64>> {
    let mut missing = Vec::new();
    for output in wanted {
        let mut at = output.start;
        let first = prepared.partition_point(|(coverage, _)| coverage.end <= output.start);
        for (coverage, _) in &prepared[first..] {
            if coverage.end <= at {
                continue;
            }
            if coverage.start >= output.end {
                break;
            }
            if at < coverage.start {
                missing.push(at..coverage.start.min(output.end));
            }
            at = at.max(coverage.end).min(output.end);
        }
        if at < output.end {
            missing.push(at..output.end);
        }
    }
    missing
}
