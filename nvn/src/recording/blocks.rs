//! Published structural recipes; dynamic CPU operands belong to each invocation.
use crate::record::{Body, Operand};
use std::{collections::BTreeMap, sync::Arc};

pub(super) struct Block {
    records: Arc<[Body]>,
    replay: Vec<usize>,
    waits: Vec<usize>,
    deferred: Vec<usize>,
    capture: Vec<usize>,
    cpu_writes: Vec<usize>,
    leases: crate::texture_lifetime::Leases,
}

impl Block {
    pub(super) fn new(records: Arc<[Body]>, leases: crate::texture_lifetime::Leases) -> Self {
        let mut block = Self {
            records,
            leases,
            replay: Vec::new(),
            waits: Vec::new(),
            deferred: Vec::new(),
            capture: Vec::new(),
            cpu_writes: Vec::new(),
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
            if matches!(
                body,
                Body::PushConst(_)
                    | Body::BindProgram(_)
                    | Body::BindUbo(_)
                    | Body::BindSsbo(_)
                    | Body::CopyStride(_)
                    | Body::CopyB2T(_)
                    | Body::BindVattr(_)
                    | Body::BindVbuf(_)
                    | Body::Draw(_)
                    | Body::DrawIdx(_)
                    | Body::DrawIdxInd(_)
                    | Body::Dispatch(_)
                    | Body::DispatchInd(_)
                    | Body::DrawMesh(_)
                    | Body::DrawMeshInd(_)
            ) {
                block.capture.push(cursor);
            }
        }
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
        if let Some(body) = self.patches.get(&cursor) {
            return Some(body);
        }
        let index = self
            .segments
            .partition_point(|s| s.start <= cursor)
            .checked_sub(1)?;
        let s = &self.segments[index];
        s.block
            .replay
            .get(cursor - s.start)
            .map(|&i| &s.block.records[i])
    }
    pub(crate) fn len(&self) -> usize {
        self.segments
            .last()
            .map_or(0, |s| s.start + s.block.replay.len())
    }
    pub(crate) fn cpu_writes(&self) -> impl Iterator<Item = &Body> {
        self.segments.iter().flat_map(|s| {
            s.block
                .cpu_writes
                .iter()
                .map(move |&i| &s.block.records[s.block.replay[i]])
        })
    }
    pub(crate) fn stats(&self) -> (usize, usize, usize, usize) {
        let commands = self.len();
        let capture = self.segments.iter().map(|s| s.block.capture.len()).sum();
        (self.segments.len(), commands, capture, self.patches.len())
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
    pub(crate) fn capture(&self) -> impl Iterator<Item = &Body> {
        self.segments.iter().flat_map(move |s| {
            s.block.capture.iter().map(move |&i| {
                self.patches
                    .get(&(s.start + i))
                    .unwrap_or(&s.block.records[s.block.replay[i]])
            })
        })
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
