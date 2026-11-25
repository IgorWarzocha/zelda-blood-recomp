//! Independent private verdicts may execute together at the first compare.
//! Every original conditional consumer stays at its original operation.
use super::{buffers, encode::synchronize_buffers, outputs::Writes, stream::Entry};
use crate::{
    Error,
    allocation::Span,
    commands::Op,
    context::Context,
    hazards::{Hazards, Ranges, Scope},
    predicate::Comparison,
};
use ash::vk;
use std::collections::HashMap;

const MAX_ROWS: usize = 64;

pub(super) struct Batch {
    pub head: usize,
    pub rows: Vec<usize>,
}

impl Batch {
    pub fn plan(entries: &[Entry<'_>]) -> Vec<Self> {
        if entries
            .iter()
            .filter_map(|e| comparison(e.op))
            .take(2)
            .count()
            != 2
        {
            return Vec::new();
        }
        let mut batches: Vec<Self> = Vec::new();
        let mut active: Option<Self> = None;
        let mut crossed = Crossed::default();
        // Output reports keep their original query sampling positions but can
        // resolve later. A prior possible output is not a ready compare input,
        // even if the original later op no longer needs to flush it.
        let mut outputs = Writes::default();
        let close = |batches: &mut Vec<Self>, batch: &mut Option<Self>, crossed: &mut Crossed| {
            if let Some(batch) = batch.take().filter(|batch| batch.rows.len() > 1) {
                batches.push(batch);
            }
            crossed.0.clear();
        };
        let ordinary_result_uses = ordinary_result_uses(entries);
        for (at, entry) in entries.iter().enumerate() {
            let op = entry.op;
            if let Some(compare) = comparison(op)
                && !entry.report_cut
                && !outputs.touches(op)
                && !ordinary_result_uses.overlaps(compare.result(), false)
            {
                if active
                    .as_ref()
                    .is_some_and(|batch| batch.rows.len() == MAX_ROWS || crossed.conflicts(op))
                {
                    close(&mut batches, &mut active, &mut crossed);
                }
                active
                    .get_or_insert_with(|| Self {
                        head: at,
                        rows: Vec::new(),
                    })
                    .rows
                    .push(at);
            } else if cut(op) {
                close(&mut batches, &mut active, &mut crossed);
                if matches!(op, Op::Barrier(b) if b.global_scope()) {
                    outputs.clear();
                }
                continue;
            }
            if matches!(
                op,
                Op::Timestamp(_) | Op::SampleReport(..) | Op::SampleBoundary(..)
            ) {
                outputs.record(op);
            }
            if entry.report_cut {
                // A later comparison cannot lend its private fault/effects to
                // an earlier host observation, even when its inputs are disjoint.
                close(&mut batches, &mut active, &mut crossed);
            }
            if active.is_some() {
                buffers::visit(op, |span, scope| crossed.record(span, scope));
                if let Some(gate) = entry.gate.and_then(|gate| gate.read_for(op)) {
                    crossed.record(&gate.span, gate.scope);
                }
            }
        }
        close(&mut batches, &mut active, &mut crossed);
        batches
    }

    pub fn comparisons<'a, 'b>(
        &'b self,
        entries: &'b [Entry<'a>],
    ) -> impl ExactSizeIterator<Item = &'a Comparison> + Clone + 'b {
        self.rows
            .iter()
            .map(|&at| comparison(entries[at].op).unwrap())
    }

    pub fn record(
        &self,
        ctx: &Context,
        cmd: vk::CommandBuffer,
        entries: &[Entry<'_>],
        seen: &mut Hazards,
        work: &mut [u64; 4],
    ) -> Result<Span, Error> {
        let compares = || self.comparisons(entries);
        let engine = compares().next().unwrap().engine();
        let table = engine.batch_data(compares().map(|compare| compare.tape_words(0).unwrap()))?;
        let dependencies = seen.access(|visit| {
            for &at in &self.rows {
                buffers::visit(entries[at].op, &mut *visit);
            }
        });
        synchronize_buffers(ctx, cmd, &dependencies, work);
        engine.record_batch(
            cmd,
            table.buffer.address + table.offset,
            self.rows.len() as u32,
        );
        // Publish the whole cohort to real conditional readers once. Later
        // ordinary accesses still see the original exact storage writes.
        let dependencies = seen.reads(|visit| {
            for compare in compares() {
                let use_ = compare.gate_read();
                visit(&use_.span, use_.scope);
            }
        });
        synchronize_buffers(ctx, cmd, &dependencies, work);
        Ok(table)
    }
}

fn comparison(op: &Op) -> Option<&Comparison> {
    match op {
        Op::Compare(compare) if compare.batchable() => Some(compare),
        _ => None,
    }
}

fn cut(op: &Op) -> bool {
    matches!(
        op,
        Op::Compare(_)
            | Op::Barrier(_)
            | Op::Scene(_)
            | Op::EventSignal(_)
            | Op::HostRead(_)
            | Op::HostRaw(_)
            | Op::SampleReduce(_)
            | Op::Astc(_)
    )
}

/// Conditional reads aren't ordinary raw inputs. A compare whose output
/// is also used as raw data retains the ordinary path and visibility scopes.
fn ordinary_result_uses(entries: &[Entry<'_>]) -> Crossed {
    let mut out = Crossed::default();
    for entry in entries {
        if let Some(compare) = comparison(entry.op) {
            out.0.entry(compare.result().buffer.handle).or_default();
        }
    }
    for entry in entries {
        if matches!(entry.op, Op::Compare(_)) {
            continue;
        }
        buffers::visit(entry.op, |span, _| {
            if let Some(access) = out.0.get_mut(&span.buffer.handle) {
                access.all.insert(span.offset, span.offset + span.len);
            }
        });
    }
    out
}

#[derive(Default)]
struct Crossed(HashMap<vk::Buffer, Access>);

#[derive(Default)]
struct Access {
    all: Ranges,
    writes: Ranges,
}

impl Crossed {
    fn record(&mut self, span: &Span, scope: Scope) {
        let access = self.0.entry(span.buffer.handle).or_default();
        let end = span.offset + span.len;
        access.all.insert(span.offset, end);
        if scope.write {
            access.writes.insert(span.offset, end);
        }
    }

    fn overlaps(&self, span: &Span, only_writes: bool) -> bool {
        self.0.get(&span.buffer.handle).is_some_and(|access| {
            let ranges = if only_writes {
                &access.writes
            } else {
                &access.all
            };
            ranges.overlaps(span.offset, span.offset + span.len)
        })
    }

    fn conflicts(&self, op: &Op) -> bool {
        let mut conflict = false;
        buffers::visit(op, |span, scope| {
            conflict |= self.overlaps(span, !scope.write)
        });
        conflict
    }
}
