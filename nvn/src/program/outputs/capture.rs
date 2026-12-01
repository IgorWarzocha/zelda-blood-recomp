//! Query leases already belong to sample Effects or the original reduction.
//! Consume each observation directly into its native words and WAIT copies.
use super::{Pending, batch, copies::Copy};
use crate::{
    Error, Samples,
    commands::Op,
    hazards::Scope,
    program::tapes::data::Patch,
    samples::{Boundary, Recording, query::Query},
    timestamp::{Batch, Report},
};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};
use std::sync::Arc;

impl Pending {
    pub fn queue(
        &mut self,
        cmd: vk::CommandBuffer,
        op: &Op,
        timestamp: Option<&Batch>,
        samples: &mut Recording,
        entry: Option<usize>,
    ) -> Result<(), Error> {
        if entry.is_some()
            && matches!(op, Op::Timestamp(_) | Op::SampleReport(..))
            && timestamp.is_some_and(|batch| {
                self.engine
                    .as_ref()
                    .is_none_or(|engine| !Arc::ptr_eq(batch.engine(), engine))
            })
        {
            return Err(Error::Invalid("native tape timestamp engine"));
        }
        if let Op::SampleReduce(queries) = op {
            if let Some(query) = queries.first() {
                self.append(op, Some(query.owner()), None, None, queries, false, entry);
            }
            return Ok(());
        }
        let (counter, report, reset) = match op {
            Op::SampleReport(owner, report) => {
                self.work[0] += 1;
                (Some(owner), Some(report), false)
            }
            Op::Timestamp(report) => {
                self.work[1] += 1;
                (None, Some(report), false)
            }
            Op::SampleBoundary(owner, boundary) => {
                let reset = matches!(boundary, Boundary::Reset);
                self.work[2] += u64::from(reset);
                (Some(owner), None, reset)
            }
            _ => return Err(Error::Invalid("non-output in report queue")),
        };
        if let Some(report) = report {
            // Sampling stays at the original operation, before the sample
            // ledger observation and any deferred destination dependency.
            timestamp
                .ok_or(Error::Invalid("report timestamp batch"))?
                .sample(cmd, report);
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
        if reset || report.is_some() || !queries.is_empty() {
            self.append(op, counter, report, timestamp, &queries, reset, entry);
        }
        Ok(())
    }

    fn append(
        &mut self,
        op: &Op,
        counter: Option<&Samples>,
        report: Option<&Report>,
        timestamp: Option<&Batch>,
        mut queries: &[Query],
        mut reset: bool,
        entry: Option<usize>,
    ) {
        if !reset && self.last_reset.is_some() && counter.map(Samples::identity) == self.last_reset
        {
            let batch = self.batches.last_mut().unwrap();
            batch.words.truncate(batch.words.len() - 8);
            self.items -= 1;
            reset = true;
        }
        self.last_reset = if reset && report.is_none() && queries.is_empty() {
            counter.map(Samples::identity)
        } else {
            None
        };
        self.items += 1;
        self.work[4] = self.work[4].max(self.items as u64);
        if entry.is_none() {
            self.writes.record(op);
            self.engine.get_or_insert_with(|| {
                timestamp
                    .map(Batch::engine)
                    .or_else(|| counter.map(Samples::engine))
                    .unwrap()
                    .clone()
            });
        }
        loop {
            let split = queries.len() + usize::from(report.is_some()) > batch::MAX_QUERY_VALUES;
            let (chunk, rest) = queries.split_at(if split {
                batch::MAX_QUERY_VALUES
            } else {
                queries.len()
            });
            let report = if split { None } else { report };
            let values = chunk.len() + usize::from(report.is_some());
            if self.batches.last().is_none_or(|batch| {
                batch.count() == batch::MAX_ROWS
                    || batch.copies.len() + values > batch::MAX_QUERY_VALUES
            }) {
                self.report_work[5] += u64::from(!self.batches.is_empty());
                self.batches.push(batch::Batch::default());
            }
            let batch = self.batches.last_mut().unwrap();
            batch.reset = (batch.words.is_empty() && reset && report.is_none() && chunk.is_empty())
                .then(|| counter.unwrap().words().clone());
            let kind = if reset {
                0
            } else if report.is_some() {
                if counter.is_some() { 3 } else { 2 }
            } else {
                1
            };
            let counter_address = counter.map_or(0, |owner| {
                let span = owner.words();
                if entry.is_none() {
                    batch.use_buffer(
                        span,
                        Scope::new(
                            P::COMPUTE_SHADER,
                            A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE,
                            true,
                        ),
                    );
                }
                span.buffer.address + span.offset
            });
            let (dst, epoch, tick) = report.map_or((0, 0, 0), |report| {
                let (pool, slot, raw, epoch) = timestamp.unwrap().result(report);
                let tick = raw.buffer.address + raw.offset;
                batch.copies.push(Copy {
                    pool,
                    slot,
                    timestamp: true,
                    raw,
                });
                if let Some(entry) = entry {
                    batch.patches.push(Patch::Report {
                        entry,
                        word: batch.words.len() + 2,
                    });
                } else {
                    batch.use_buffer(
                        &report.dst,
                        Scope::new(P::COMPUTE_SHADER, A::SHADER_STORAGE_WRITE, true),
                    );
                }
                (report.dst.buffer.address + report.dst.offset, epoch, tick)
            });
            // One precise value fits in the row itself. Only a genuine
            // multi-query observation needs an address list.
            let mut first_result = batch.pointers.len() as u64;
            let mut dense = batch.words.is_empty() && report.is_none();
            for (at, query) in chunk.iter().enumerate() {
                let (pool, slot, raw) = query.result();
                if dense && at != 0 {
                    let base = &batch.copies[0].raw;
                    dense = Arc::ptr_eq(&raw.buffer, &base.buffer)
                        && raw.offset == base.offset + at as u64 * 8;
                }
                let address = raw.buffer.address + raw.offset;
                if chunk.len() == 1 {
                    first_result = address;
                } else {
                    batch.pointers.push(address);
                }
                batch.copies.push(Copy {
                    pool,
                    slot,
                    timestamp: false,
                    raw,
                });
            }
            batch.dense = dense && !chunk.is_empty();
            batch.direct_counter = (batch.dense && reset && chunk.len() == 1)
                .then(|| counter.map(|owner| owner.words().clone()))
                .flatten();
            batch.words.extend([
                kind,
                counter_address,
                dst,
                epoch,
                tick,
                first_result,
                chunk.len() as u64,
                0,
            ]);
            if !split {
                break;
            }
            self.report_work[6] += 1;
            queries = rest;
            reset = false;
        }
    }
}
