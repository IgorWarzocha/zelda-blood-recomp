//! Independent private verdicts may execute together at the first compare.
//! Every original conditional consumer stays at its original operation.
use super::{buffers, encode::synchronize_buffers, outputs::Writes, stream::Entry};
use crate::{
    Error, allocation::Span, commands::Op, context::Context, hazards::Hazards,
    predicate::Comparison,
};
use ash::vk;
use std::collections::HashSet;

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
            crossed.clear();
        };
        for (at, entry) in entries.iter().enumerate() {
            let op = entry.op;
            if let Some(compare) = comparison(op)
                && !entry.report_cut
                && !outputs.touches(op)
            {
                if active
                    .as_ref()
                    .is_some_and(|batch| batch.rows.len() == MAX_ROWS || crossed.conflicts(compare))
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
                crossed.record(*entry);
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
        let table = engine.batch_data(compares().map(|compare| compare.table_words(0)))?;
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
        let dependencies = seen.read_only(|visit| {
            for compare in compares() {
                let use_ = compare.gate().read();
                visit(&use_.span, use_.scope);
            }
        });
        synchronize_buffers(ctx, cmd, &dependencies, work);
        Ok(table)
    }
}

/// Borrow the existing matcher's live output cut. Only the dependency span of
/// each recorded cohort needs qualification; no second schedule or report map.
pub(super) struct Validation<'a> {
    batches: &'a [Batch],
    row: usize,
    crossed: Crossed,
}

impl<'a> Validation<'a> {
    pub fn new(batches: &'a [Batch]) -> Self {
        Self {
            batches,
            row: 0,
            crossed: Crossed::default(),
        }
    }

    pub fn check(
        &mut self,
        at: usize,
        entry: Entry<'_>,
        entries: &[Entry<'_>],
        pending: &Writes,
    ) -> bool {
        let Some(batch) = self.batches.first() else {
            return true;
        };
        if at < batch.head {
            return true;
        }
        // Every moved comparison must already have its earlier report inputs
        // ready at the head, not merely at its original later position.
        if at == batch.head
            && batch
                .rows
                .iter()
                .any(|&row| pending.touches(entries[row].op))
        {
            return false;
        }
        if batch.rows[self.row] == at {
            let Some(compare) = comparison(entry.op) else {
                return false;
            };
            if entry.report_cut || self.crossed.conflicts(compare) {
                return false;
            }
            self.row += 1;
        } else if cut(entry.op) || entry.report_cut {
            return false;
        }
        if self.row == batch.rows.len() {
            self.batches = &self.batches[1..];
            self.row = 0;
            self.crossed.clear();
        } else {
            self.crossed.record(entry);
        }
        true
    }
}

fn comparison(op: &Op) -> Option<&Comparison> {
    match op {
        Op::Compare(compare) if compare.batchable() => Some(compare),
        _ => None,
    }
}

fn cut(op: &Op) -> bool {
    match op {
        Op::Compare(_)
        | Op::Barrier(_)
        | Op::Scene(_)
        | Op::EventSignal(_)
        | Op::HostRead(_)
        | Op::HostRaw(_)
        | Op::SampleReduce(_)
        | Op::Astc(_) => true,
        // Shaders that perform storage or unenumerated page-table STG/ATOM
        // writes can target arbitrary guest addresses; never hoist later
        // predicate comparisons across them.
        Op::Launch(launch) => launch.shader_storage_writes() || launch.buffer_scope().scope.write,
        _ => false,
    }
}

/// Verdict words come from the predicate engine's private page allocator.
/// Only their original Comparison and Gate can address them. Guest operands
/// cannot alias these leases, so track their producer/consumer identity rather
/// than rewalking every ordinary draw input to rediscover that separation.
#[derive(Default)]
struct Crossed {
    writes: Writes,
    gates: HashSet<usize>,
}

impl Crossed {
    fn clear(&mut self) {
        self.writes.clear();
        self.gates.clear();
    }

    fn record(&mut self, entry: Entry<'_>) {
        if let Op::Compare(compare) = entry.op {
            // A repeated Source can execute the same private verdict again.
            // Such writes cannot share an unordered parallel dispatch.
            self.gates.insert(compare.gate_identity());
            return;
        }
        if let Some(gate) = entry.gate.filter(|gate| gate.read_for(entry.op).is_some()) {
            self.gates.insert(gate as *const _ as usize);
        }
        // Launch already owns this immutable scope. Most draws are read-only
        // in the buffer domain and cannot change a later comparison's input.
        if buffers::scope(entry.op, entry.gate).scope.write {
            self.writes.record(entry.op);
        }
    }

    fn conflicts(&self, compare: &Comparison) -> bool {
        self.gates.contains(&compare.gate_identity())
            || compare.reads().any(|span| self.writes.overlaps(span))
    }
}
