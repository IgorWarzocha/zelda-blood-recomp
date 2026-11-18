//! Retain destination geometry, not writer admission or canonical authority.
use super::*;
use crate::recording::Commands;

type Interval = (u64, u64);

pub(in crate::native::asynchronous) struct ReplayWrites {
    first: usize,
    // Device-only reports also need successful catalogue resolution.
    last_report: Option<(usize, u64)>,
    offsets: Vec<(usize, usize)>,
    intervals: Vec<Interval>,
}

impl ReplayWrites {
    fn build(runtime: &Runtime, commands: &Commands, first: usize) -> Result<Self, Error> {
        let mut plan = Self {
            first,
            last_report: None,
            offsets: Vec::new(),
            intervals: Vec::new(),
        };
        let mut catalog = None;
        // Resolve only the original admission suffix and in its original
        // order. Do not cache failed/partial plans or move faults to enqueue.
        for (cursor, command) in commands.cpu_writes(first) {
            let offset = plan.intervals.len();
            match command {
                Body::SignalEvent(signal) => {
                    let address = signal.storage.value();
                    plan.intervals
                        .push((address, address.checked_add(4).ok_or(Error::Argument)?));
                }
                Body::ReportCounter(counter) => {
                    let catalog = match catalog {
                        Some(ref catalog) => catalog,
                        None => catalog.insert(runtime.pool_catalog()?),
                    };
                    let address = counter.address.value();
                    let spans = catalog.spans(address, 16).map_err(|error| {
                        error.context(format!("resolve GPU range {address:#x}+0x10"))
                    })?;
                    plan.last_report = Some((cursor, catalog.mapping_generation()));
                    for span in spans {
                        if let Some(base) = span.cpu_address {
                            plan.intervals
                                .push((base, base.checked_add(span.size).ok_or(Error::Argument)?));
                        }
                    }
                }
                _ => continue,
            }
            if offset != plan.intervals.len() {
                plan.offsets.push((cursor, offset));
            }
        }
        Ok(plan)
    }

    fn reusable(&self, runtime: &Runtime, first: usize) -> Result<bool, Error> {
        if first < self.first {
            return Ok(false);
        }
        if let Some((cursor, generation)) = self.last_report
            && cursor >= first
        {
            return Ok(runtime.pool_catalog()?.mapping_generation() == generation);
        }
        Ok(true)
    }

    fn suffix(&self, first: usize) -> &[Interval] {
        // A suspended current command has not retired. Its releases stay
        // reserved; earlier ones must never move to a newer prefix epoch.
        let index = self.offsets.partition_point(|&(cursor, _)| cursor < first);
        let offset = self
            .offsets
            .get(index)
            .map_or(self.intervals.len(), |&(_, offset)| offset);
        &self.intervals[offset..]
    }
}

impl Runtime {
    pub(super) fn admit_replay_writes(
        &self,
        queue: u64,
        job: &mut Job,
    ) -> Result<Option<WriteAdmission>, Error> {
        let present_interval;
        let (intervals, plan) = match &job.kind {
            Kind::Commands {
                sequence, commands, ..
            } => {
                let first = self
                    .renderer
                    .as_ref()
                    .ok_or(Error::Argument)?
                    .submission_cursor(queue, *sequence)?;
                let (plan, observation) = match &mut job.replay_writes {
                    Some(plan) if plan.reusable(self, first)? => (plan, "reuse"),
                    cache => (
                        cache.insert(ReplayWrites::build(self, commands, first)?),
                        "build",
                    ),
                };
                (plan.suffix(first), observation)
            }
            Kind::Present(present) if present.retained.is_some() || self.frame_dump.is_some() => {
                let address = present.window.checked_add(80).ok_or(Error::Argument)?;
                present_interval = (address, address.checked_add(8).ok_or(Error::Argument)?);
                (std::slice::from_ref(&present_interval), "present")
            }
            Kind::Present(_) => (&[][..], "present"),
        };
        // No catalogue guard crosses into the live writer transaction.
        Ok(self
            .begin_pending_writes(intervals)?
            .map(|epoch| WriteAdmission {
                epoch,
                plan,
                ranges: intervals.len(),
            }))
    }
}
