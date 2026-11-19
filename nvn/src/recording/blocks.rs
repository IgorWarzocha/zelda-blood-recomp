//! Published structural recipes; dynamic CPU operands belong to each invocation.
use crate::record::{Body, Operand};
use std::{
    collections::BTreeMap,
    sync::{Arc, OnceLock},
};

pub(super) struct Block {
    records: Arc<[Body]>,
    replay: Vec<usize>,
    waits: Vec<usize>,
    deferred: Vec<usize>,
    actions: Vec<super::PreparationAction>,
    tape: draw_stream::Tape,
    registers: Vec<OnceLock<Option<Box<super::registers::Run>>>>,
    cpu_writes: Vec<usize>,
    leases: crate::texture_lifetime::Leases,
    trace_id: OnceLock<u64>,
}

impl Block {
    pub(super) fn new(records: Arc<[Body]>, leases: crate::texture_lifetime::Leases) -> Self {
        let mut block = Self {
            records,
            leases,
            replay: Vec::new(),
            waits: Vec::new(),
            deferred: Vec::new(),
            actions: Vec::new(),
            registers: Vec::new(),
            tape: Default::default(),
            cpu_writes: Vec::new(),
            trace_id: OnceLock::new(),
        };
        for (index, body) in block.records.iter().enumerate() {
            if matches!(body, Body::Begin | Body::End) {
                continue;
            }
            if matches!(body, Body::WaitSync(_)) {
                block.waits.push(index);
                continue;
            }
            let cursor = block.replay.len();
            block.replay.push(index);
            use draw_stream::Launch;
            let launch = match body {
                Body::Draw(d) => Some(Launch::draw(
                    d.primitive,
                    d.count,
                    d.instances,
                    d.first,
                    0,
                    d.base_instance,
                    None,
                )),
                Body::DrawIdx(d) => Some(Launch::draw(
                    d.primitive,
                    d.count,
                    d.instances,
                    0,
                    d.base_vertex,
                    d.base_instance,
                    Some((d.index_buffer.value(), d.index_type)),
                )),
                Body::Dispatch(d) => Some(Launch::dispatch([d.x, d.y, d.z])),
                _ => None,
            };
            if let Some(launch) = launch {
                block.tape.emit(cursor, launch);
            }
            let deferred = match body {
                Body::PushConst(p) => matches!(p.words, Operand::Deferred { .. }),
                Body::BindTex(b) | Body::BindImg(b) | Body::BindSamp(b) => {
                    matches!(b.handles, Operand::Deferred { .. })
                }
                _ => false,
            };
            if deferred {
                block.deferred.push(cursor);
            }
            if matches!(body, Body::SignalEvent(_) | Body::ReportCounter(_)) {
                block.cpu_writes.push(cursor);
            }
            super::PreparationAction::compile(body, cursor, &mut block.actions);
        }
        block.registers = std::iter::repeat_with(OnceLock::new)
            .take(block.replay.len())
            .collect();
        block
    }
}

#[derive(Clone)]
struct Segment {
    start: usize,
    block: Arc<Block>,
}

/// No handle lookup or guest memory access after the submission snapshot.
#[derive(Clone, Default)]
pub(crate) struct Commands {
    segments: Arc<[Segment]>,
    patches: Arc<BTreeMap<usize, Body>>,
}

impl Commands {
    pub(super) fn new(blocks: Vec<Arc<Block>>) -> Self {
        let mut start = 0;
        let segments: Vec<_> = blocks
            .into_iter()
            .map(|block| {
                let segment = Segment { start, block };
                start += segment.block.replay.len();
                segment
            })
            .collect();
        Self {
            segments: segments.into(),
            patches: Arc::default(),
        }
    }
    pub(crate) fn get(&self, cursor: usize) -> Option<&Body> {
        self.instruction(cursor).map(|(body, _)| body)
    }
    pub(crate) fn instruction(
        &self,
        cursor: usize,
    ) -> Option<(&Body, Option<&draw_stream::Launch>)> {
        if let Some(body) = self.patches.get(&cursor) {
            return Some((body, None));
        }
        let index = self
            .segments
            .partition_point(|s| s.start <= cursor)
            .checked_sub(1)?;
        let s = &self.segments[index];
        s.block
            .replay
            .get(cursor - s.start)
            .map(|&i| (&s.block.records[i], s.block.tape.at(cursor - s.start)))
    }
    pub(crate) fn len(&self) -> usize {
        self.segments
            .last()
            .map_or(0, |s| s.start + s.block.replay.len())
    }
    pub(crate) fn register_run(
        &self,
        cursor: usize,
        budget: usize,
    ) -> Option<(&super::Registers, usize, &'static str)> {
        let index = self
            .segments
            .partition_point(|s| s.start <= cursor)
            .checked_sub(1)?;
        let segment = &self.segments[index];
        let relative = cursor - segment.start;
        let block = &segment.block;
        // End-record/publish only allocates empty cells. Compile the next
        // bounded run on its replay owner, not the guest producer's path.
        let run = block
            .registers
            .get(relative)?
            .get_or_init(|| super::registers::compile_at(&block.records, &block.replay, relative))
            .as_deref()?;
        if run.commands > budget
            || self
                .patches
                .range(cursor..cursor + run.commands)
                .next()
                .is_some()
        {
            return None;
        }
        Some((&run.registers, run.commands, run.operation))
    }
    pub(crate) fn cpu_writes(&self, first: usize) -> impl Iterator<Item = (usize, &Body)> {
        self.segments.iter().flat_map(move |s| {
            let remaining = s
                .block
                .cpu_writes
                .partition_point(|&cursor| s.start + cursor < first);
            s.block.cpu_writes[remaining..]
                .iter()
                .map(move |&i| (s.start + i, &s.block.records[s.block.replay[i]]))
        })
    }
    pub(crate) fn stats(&self) -> (usize, usize, usize, usize) {
        let commands = self.len();
        let capture = self.segments.iter().map(|s| s.block.actions.len()).sum();
        (self.segments.len(), commands, capture, self.patches.len())
    }
    pub(crate) fn trace_recipe(&self) -> impl std::fmt::Display + '_ {
        struct Recipe<'a>(&'a Commands);
        impl std::fmt::Display for Recipe<'_> {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

                // Only the armed trace formats this value. IDs name the exact
                // published block, not a recycled address, handle or shape.
                static NEXT: AtomicU64 = AtomicU64::new(1);
                let (blocks, bodies, actions, patched) = self.0.stats();
                write!(
                    f,
                    "blocks={blocks} bodies={bodies} actions={actions} deferred_patches={patched}"
                )?;
                if blocks > 48 {
                    return f.write_str(" recipe=omitted");
                }
                f.write_str(" recipe=[")?;
                for (index, segment) in self.0.segments.iter().enumerate() {
                    let block = &segment.block;
                    let id = block.trace_id.get_or_init(|| NEXT.fetch_add(1, Relaxed));
                    if index != 0 {
                        f.write_str(",")?;
                    }
                    write!(f, "{id}:{}:{}", block.replay.len(), block.actions.len())?;
                }
                f.write_str("]")
            }
        }
        Recipe(self)
    }
    pub(crate) fn waits(&self) -> impl Iterator<Item = &Body> {
        self.segments
            .iter()
            .flat_map(|s| s.block.waits.iter().map(|&i| &s.block.records[i]))
    }
    pub(crate) fn deferred(&self) -> impl Iterator<Item = usize> + '_ {
        self.segments
            .iter()
            .flat_map(|s| s.block.deferred.iter().map(|&i| s.start + i))
    }
    pub(crate) fn actions(&self) -> impl Iterator<Item = (usize, &super::PreparationAction)> {
        self.segments
            .iter()
            .flat_map(|s| s.block.actions.iter().map(move |a| (s.start, a)))
    }
    pub(crate) fn patch(&mut self, cursor: usize, body: Body) {
        Arc::make_mut(&mut self.patches).insert(cursor, body);
    }
    pub(crate) fn leases(
        &self,
        owners: &crate::texture_lifetime::Owners,
    ) -> crate::texture_lifetime::Leases {
        owners.lease(
            self.segments
                .iter()
                .flat_map(|s| s.block.leases.ids().iter().copied()),
        )
    }
}
