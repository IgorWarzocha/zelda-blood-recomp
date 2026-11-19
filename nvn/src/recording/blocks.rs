//! Published structural recipes; dynamic CPU operands belong to each invocation.
use crate::record::{Body, Operand};
use std::{
    collections::BTreeMap,
    sync::{Arc, OnceLock},
};

/// Indirect records contain locations, never speculative GPU arguments.
pub(crate) enum Launch {
    Normalized(draw_stream::Launch),
    IndexedIndirect(crate::record::DrawIndexedIndirect),
    Mesh(crate::record::DrawMesh),
    MeshIndirect(crate::record::DrawMeshIndirect),
    DispatchIndirect(u64),
}

pub(crate) struct Block {
    records: Vec<Body>,
    waits: Vec<usize>,
    deferred: Vec<usize>,
    actions: Vec<super::PreparationAction>,
    tape: draw_stream::Tape<Launch>,
    registers: Vec<OnceLock<Option<Box<super::registers::Run>>>>,
    cpu_writes: Vec<usize>,
    _leases: crate::texture_lifetime::Leases,
    trace_id: OnceLock<u64>,
}

impl Block {
    pub(crate) fn body(&self) -> &[Body] {
        &self.records[1..self.records.len() - 1]
    }
    pub(super) fn new(
        records: Vec<Body>,
        leases: crate::texture_lifetime::Leases,
    ) -> Result<Self, crate::RecordError> {
        if !matches!(records.first(), Some(Body::Begin))
            || !matches!(records.last(), Some(Body::End))
        {
            return Err(crate::RecordError::Corrupt);
        }
        let mut block = Self {
            records,
            _leases: leases,
            waits: Vec::new(),
            deferred: Vec::new(),
            actions: Vec::new(),
            registers: Vec::new(),
            tape: Default::default(),
            cpu_writes: Vec::new(),
            trace_id: OnceLock::new(),
        };
        for (index, body) in block.records.iter().enumerate() {
            if matches!(body, Body::Call(_) | Body::Jump(_))
                || (matches!(body, Body::End) && index + 1 != block.records.len())
            {
                return Err(crate::RecordError::Corrupt);
            }
            if matches!(body, Body::Begin | Body::End) {
                continue;
            }
            if matches!(body, Body::WaitSync(_)) {
                block.waits.push(index);
                continue;
            }
            let cursor = block.tape.len();
            use draw_stream::Launch as Direct;
            let launch = match body {
                Body::Draw(d) => Some(Launch::Normalized(Direct::draw(
                    d.primitive,
                    d.count,
                    d.instances,
                    d.first,
                    0,
                    d.base_instance,
                    None,
                ))),
                Body::DrawIdx(d) => Some(Launch::Normalized(Direct::draw(
                    d.primitive,
                    d.count,
                    d.instances,
                    0,
                    d.base_vertex,
                    d.base_instance,
                    Some((d.index_buffer.value(), d.index_type)),
                ))),
                Body::Dispatch(d) => Some(Launch::Normalized(Direct::dispatch([d.x, d.y, d.z]))),
                Body::DrawIdxInd(d) => Some(Launch::IndexedIndirect(*d)),
                Body::DrawMesh(d) => Some(Launch::Mesh(*d)),
                Body::DrawMeshInd(d) => Some(Launch::MeshIndirect(*d)),
                Body::DispatchInd(d) => Some(Launch::DispatchIndirect(d.indirect.value())),
                _ => None,
            };
            block.tape.emit(index, launch);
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
            .take(block.tape.len())
            .collect();
        Ok(block)
    }
}

#[derive(Clone)]
struct Segment {
    start: usize,
    block: Arc<Block>,
}

pub(crate) enum Step<'a> {
    Registers(&'a super::Registers, usize, &'static str),
    Command(&'a Body, Option<&'a Launch>),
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
                start += segment.block.tape.len();
                segment
            })
            .collect();
        Self {
            segments: segments.into(),
            patches: Arc::default(),
        }
    }
    pub(crate) fn get(&self, cursor: usize) -> Option<&Body> {
        if let Some(body) = self.patches.get(&cursor) {
            return Some(body);
        }
        let index = self
            .segments
            .partition_point(|s| s.start <= cursor)
            .checked_sub(1)?;
        let segment = &self.segments[index];
        Some(&segment.block.records[segment.block.tape.source(cursor - segment.start)?])
    }
    pub(crate) fn len(&self) -> usize {
        self.segments
            .last()
            .map_or(0, |s| s.start + s.block.tape.len())
    }
    /// Execution and compile lookahead each retain their own segment cursor.
    /// The same fetch selects the instruction or its bounded register program.
    pub(crate) fn step(
        &self,
        cursor: usize,
        segment: &mut usize,
        budget: usize,
    ) -> Option<Step<'_>> {
        if let Some(patched) = self.patches.get(&cursor) {
            return Some(Step::Command(patched, None));
        }
        let current = self.segments.get(*segment)?;
        if cursor < current.start || cursor - current.start >= current.block.tape.len() {
            *segment = self
                .segments
                .partition_point(|s| s.start <= cursor)
                .checked_sub(1)?;
        }
        let s = &self.segments[*segment];
        let block = &s.block;
        let at = cursor - s.start;
        let (source, launch) = block.tape.at(at)?;
        if launch.is_none()
            && let Some(run) = block.registers[at]
                .get_or_init(|| super::registers::compile_at(&block.records, &block.tape, at))
                .as_deref()
            && run.commands <= budget
            && (self.patches.is_empty()
                || self
                    .patches
                    .range(cursor..cursor + run.commands)
                    .next()
                    .is_none())
        {
            return Some(Step::Registers(&run.registers, run.commands, run.operation));
        }
        Some(Step::Command(&block.records[source], launch))
    }
    pub(crate) fn cpu_writes(&self, first: usize) -> impl Iterator<Item = (usize, &Body)> {
        self.segments.iter().flat_map(move |s| {
            let remaining = s
                .block
                .cpu_writes
                .partition_point(|&cursor| s.start + cursor < first);
            s.block.cpu_writes[remaining..].iter().map(move |&i| {
                (
                    s.start + i,
                    &s.block.records[s.block.tape.source(i).unwrap()],
                )
            })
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
                    write!(f, "{id}:{}:{}", block.tape.len(), block.actions.len())?;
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
}
