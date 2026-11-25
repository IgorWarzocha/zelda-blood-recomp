//! Original query leases move straight into the bounded native report steps.
use super::{Work, copies::Copy};
use crate::{
    Error, Samples,
    commands::Op,
    hazards::{Scope, Uses},
    samples::{Boundary, Recording, query::Query},
    timestamp::{Batch, Report},
};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};

pub(in crate::program) const MAX_QUERY_VALUES: usize = 4096;

enum Queries<'a> {
    Pending(std::vec::IntoIter<Query>),
    Issued(&'a [Query]),
}

impl Queries<'_> {
    fn as_slice(&self) -> &[Query] {
        match self {
            Self::Pending(queries) => queries.as_slice(),
            Self::Issued(queries) => queries,
        }
    }
}

pub(in crate::program) struct Step<'a> {
    pub counter: Option<&'a Samples>,
    pub report: Option<&'a Report>,
    pub timestamp: Option<&'a Batch>,
    queries: Queries<'a>,
    pub reset: bool,
}

impl<'a> Step<'a> {
    pub fn capture(
        cmd: vk::CommandBuffer,
        op: &'a Op,
        timestamp: Option<&'a Batch>,
        samples: &mut Recording,
        work: &mut Work,
    ) -> Result<Option<Self>, Error> {
        if let Op::SampleReduce(queries) = op {
            return Ok(queries.first().map(|query| Self {
                counter: Some(query.owner()),
                report: None,
                timestamp: None,
                queries: Queries::Issued(queries),
                reset: false,
            }));
        }
        let (counter, report, reset) = match op {
            Op::SampleReport(owner, report) => {
                work[0] += 1;
                (Some(owner), Some(report), false)
            }
            Op::Timestamp(report) => {
                work[1] += 1;
                (None, Some(report), false)
            }
            Op::SampleBoundary(owner, boundary) => {
                let reset = matches!(boundary, Boundary::Reset);
                work[2] += u64::from(reset);
                (Some(owner), None, reset)
            }
            _ => return Err(Error::Invalid("non-output in report queue")),
        };
        if let Some(report) = report {
            let batch = timestamp.ok_or(Error::Invalid("report timestamp batch"))?;
            // Sampling remains at the original operation, before observation
            // or any deferred destination dependency.
            batch.sample(cmd, report);
        }
        let queries = if let Some(owner) = counter {
            samples.observe(
                owner,
                if reset {
                    Boundary::Reset
                } else {
                    Boundary::Report
                },
            )?
        } else {
            Vec::new()
        };
        Ok(
            (reset || report.is_some() || !queries.is_empty()).then_some(Self {
                counter,
                report,
                timestamp,
                queries: Queries::Pending(queries.into_iter()),
                reset,
            }),
        )
    }

    /// No observer crossed these adjacent deferred effects. Apply the reset
    /// directly to this observation's accumulator instead of transporting a row
    /// that stores zero only for the following row to load it again.
    pub fn absorb_reset(&mut self, previous: &Self) -> bool {
        if self.reset
            || !previous.reset
            || previous.report.is_some()
            || !previous.queries.as_slice().is_empty()
            || !self
                .counter
                .zip(previous.counter)
                .is_some_and(|(a, b)| a.same(b))
        {
            return false;
        }
        self.reset = true;
        self.timestamp = self.timestamp.or(previous.timestamp);
        true
    }

    /// Oversized observations reset at their first bounded prefix and publish
    /// the report at the last. Query handles move once without cloning.
    pub fn prefix(&mut self) -> Option<Self> {
        if self.query_values() <= MAX_QUERY_VALUES {
            return None;
        }
        let queries = match &mut self.queries {
            Queries::Pending(queries) => Queries::Pending(
                queries
                    .by_ref()
                    .take(MAX_QUERY_VALUES)
                    .collect::<Vec<_>>()
                    .into_iter(),
            ),
            Queries::Issued(queries) => {
                let (prefix, rest) = queries.split_at(MAX_QUERY_VALUES);
                *queries = rest;
                Queries::Issued(prefix)
            }
        };
        Some(Self {
            counter: self.counter,
            report: None,
            timestamp: self.timestamp,
            queries,
            reset: std::mem::take(&mut self.reset),
        })
    }

    pub fn query_values(&self) -> usize {
        self.queries.as_slice().len() + usize::from(self.report.is_some())
    }

    pub fn track(&self, uses: &mut Uses) {
        if let Some(owner) = self.counter {
            uses.add(
                owner.words(),
                Scope::new(
                    P::COMPUTE_SHADER,
                    A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE,
                    true,
                ),
            );
        }
        if let Some(report) = self.report {
            uses.add(
                &report.dst,
                Scope::new(P::COMPUTE_SHADER, A::SHADER_STORAGE_WRITE, true),
            );
        }
    }

    pub fn encode(&self, words: &mut Vec<u64>, pointers: &mut Vec<u64>, copies: &mut Vec<Copy>) {
        let counter = self.counter.map_or(0, |owner| {
            let span = owner.words();
            span.buffer.address + span.offset
        });
        let (dst, epoch, tick) = self.report.map_or((0, 0, 0), |report| {
            let (pool, slot, raw, epoch) = self.timestamp.unwrap().result(report);
            let tick = raw.buffer.address + raw.offset;
            copies.push(Copy {
                pool,
                slot,
                timestamp: true,
                raw,
            });
            (report.dst.buffer.address + report.dst.offset, epoch, tick)
        });
        let first = pointers.len();
        for query in self.queries.as_slice() {
            let (pool, slot, raw) = query.result();
            pointers.push(raw.buffer.address + raw.offset);
            copies.push(Copy {
                pool,
                slot,
                timestamp: false,
                raw,
            });
        }
        let kind = if self.reset {
            0
        } else if self.report.is_some() {
            if self.counter.is_some() { 3 } else { 2 }
        } else {
            1
        };
        words.extend([
            kind,
            counter,
            dst,
            epoch,
            tick,
            first as u64,
            self.queries.as_slice().len() as u64,
            0,
        ]);
    }
}
