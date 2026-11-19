//! Published structural recipes; dynamic CPU operands belong to each invocation.
use crate::record::{Body, Operand};
use std::sync::{Arc, OnceLock};

/// Indirect records contain locations, never speculative GPU arguments.
pub enum Launch {
    Normalized(draw_stream::Launch),
    IndexedIndirect(crate::record::DrawIndexedIndirect),
    Mesh(crate::record::DrawMesh),
    MeshIndirect(crate::record::DrawMeshIndirect),
    DispatchIndirect(u64),
}

enum Code {
    Scalar,
    Registers(Box<super::registers::Run>),
    Operand(usize),
}

pub(crate) struct Block {
    records: Vec<Body>,
    waits: Vec<usize>,
    deferred: Vec<usize>,
    actions: Vec<super::PreparationAction>,
    tape: draw_stream::Tape<Launch>,
    code: Vec<Code>,
    cpu_writes: Vec<usize>,
    _leases: crate::texture_lifetime::Leases,
    trace_id: OnceLock<u64>,
}

impl Block {
    pub(super) fn new(
        records: Vec<Body>,
        leases: crate::texture_lifetime::Leases,
    ) -> Result<Self, crate::RecordError> {
        let mut block = Self {
            records,
            _leases: leases,
            waits: Vec::new(),
            deferred: Vec::new(),
            actions: Vec::new(),
            code: Vec::new(),
            tape: Default::default(),
            cpu_writes: Vec::new(),
            trace_id: OnceLock::new(),
        };
        for (index, body) in block.records.iter().enumerate() {
            if matches!(
                body,
                Body::Call(_) | Body::Jump(_) | Body::Begin | Body::End
            ) {
                return Err(crate::RecordError::Corrupt);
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
            block.code.push(if deferred {
                Code::Operand(block.deferred.len())
            } else {
                Code::Scalar
            });
            if deferred {
                block.deferred.push(cursor);
            }
            if matches!(body, Body::SignalEvent(_) | Body::ReportCounter(_)) {
                block.cpu_writes.push(cursor);
            }
            super::PreparationAction::compile(body, cursor, &mut block.actions);
        }
        let mut at = 0;
        while at < block.code.len() {
            if let Some(run) = super::registers::compile_at(&block.records, &block.tape, at) {
                let next = at + run.commands;
                block.code[at] = Code::Registers(run);
                at = next;
            } else {
                at += 1;
            }
        }
        Ok(block)
    }
}

#[derive(Clone)]
struct Segment {
    start: usize,
    operand_base: usize,
    block: Arc<Block>,
}

pub enum Step<'a> {
    Registers(&'a super::Registers, usize, &'static str),
    Command(&'a Body, Option<&'a Launch>),
}

/// No handle lookup or guest memory access after the submission snapshot.
#[derive(Clone, Default)]
pub struct Commands {
    segments: Arc<[Segment]>,
    operands: Arc<[Body]>,
}

impl Commands {
    pub(super) fn new(blocks: Vec<Arc<Block>>) -> Self {
        let mut start = 0;
        let mut operand_base = 0;
        let segments: Vec<_> = blocks
            .into_iter()
            .map(|block| {
                let segment = Segment {
                    start,
                    operand_base,
                    block,
                };
                operand_base += segment.block.deferred.len();
                start += segment.block.tape.len();
                segment
            })
            .collect();
        Self {
            segments: segments.into(),
            operands: Arc::default(),
        }
    }
    pub fn get(&self, cursor: usize) -> Option<&Body> {
        let index = self
            .segments
            .partition_point(|s| s.start <= cursor)
            .checked_sub(1)?;
        let segment = &self.segments[index];
        let at = cursor - segment.start;
        if let Code::Operand(slot) = segment.block.code.get(at)?
            && let Some(body) = self.operands.get(segment.operand_base + slot)
        {
            return Some(body);
        }
        Some(&segment.block.records[segment.block.tape.source(at)?])
    }
    pub fn len(&self) -> usize {
        self.segments
            .last()
            .map_or(0, |s| s.start + s.block.tape.len())
    }
    /// Execution and compile lookahead each retain their own segment cursor.
    /// The same fetch selects the instruction or its bounded register program.
    pub fn step(&self, cursor: usize, segment: &mut usize, budget: usize) -> Option<Step<'_>> {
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
        match &block.code[at] {
            Code::Registers(run) if run.commands <= budget => {
                return Some(Step::Registers(&run.registers, run.commands, run.operation));
            }
            Code::Operand(slot) => {
                return Some(Step::Command(
                    self.operands.get(s.operand_base + slot)?,
                    None,
                ));
            }
            _ => {}
        }
        Some(Step::Command(&block.records[source], launch))
    }
    pub fn cpu_writes(&self, first: usize) -> impl Iterator<Item = (usize, &Body)> {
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
    pub fn stats(&self) -> (usize, usize, usize, usize) {
        let commands = self.len();
        let capture = self.segments.iter().map(|s| s.block.actions.len()).sum();
        (self.segments.len(), commands, capture, self.operands.len())
    }
    pub fn trace_recipe(&self) -> impl std::fmt::Display + '_ {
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
    pub fn waits(&self) -> impl Iterator<Item = &Body> {
        self.segments
            .iter()
            .flat_map(|s| s.block.waits.iter().map(|&i| &s.block.records[i]))
    }
    pub fn deferred(&self) -> impl Iterator<Item = usize> + '_ {
        self.segments
            .iter()
            .flat_map(|s| s.block.deferred.iter().map(|&i| s.start + i))
    }
    pub fn actions(&self) -> impl Iterator<Item = (usize, &super::PreparationAction)> {
        self.segments
            .iter()
            .flat_map(|s| s.block.actions.iter().map(move |a| (s.start, a)))
    }
    pub fn bind_operands<E>(
        &mut self,
        mut read: impl FnMut(u64, usize) -> Result<Vec<u8>, E>,
        invalid: impl Fn() -> E,
    ) -> Result<(), E> {
        let mut bound = Vec::new();
        for segment in self.segments.iter() {
            for &i in &segment.block.deferred {
                let source = segment.block.tape.source(i).ok_or_else(&invalid)?;
                let mut body = segment.block.records[source].clone();
                match &mut body {
                    Body::PushConst(push) => {
                        let Operand::Deferred { source, .. } = &push.words else {
                            return Err(invalid());
                        };
                        let n = usize::try_from(push.bytes)
                            .ok()
                            .filter(|&n| n > 0 && n <= 256 && n % 4 == 0)
                            .ok_or_else(&invalid)?;
                        let bytes = read(source.value(), n)?;
                        if bytes.len() != n {
                            return Err(invalid());
                        }
                        let mut words = [0; 64];
                        for (dst, b) in words.iter_mut().zip(bytes.chunks_exact(4)) {
                            *dst = u32::from_le_bytes(b.try_into().unwrap());
                        }
                        push.words = Operand::Immediate(words);
                    }
                    Body::BindTex(bind) | Body::BindImg(bind) | Body::BindSamp(bind) => {
                        let Operand::Deferred { source, .. } = &bind.handles else {
                            return Err(invalid());
                        };
                        let n = usize::try_from(bind.count)
                            .ok()
                            .filter(|&n| n <= 32)
                            .ok_or_else(&invalid)?
                            * 8;
                        let bytes = read(source.value(), n)?;
                        if bytes.len() != n {
                            return Err(invalid());
                        }
                        let mut handles = [0; 32];
                        for (dst, b) in handles.iter_mut().zip(bytes.chunks_exact(8)) {
                            *dst = u64::from_le_bytes(b.try_into().unwrap());
                        }
                        bind.handles = Operand::Immediate(handles);
                    }
                    _ => return Err(invalid()),
                }
                bound.push(body);
            }
        }
        self.operands = bound.into();
        Ok(())
    }
}
