//! Original resource receipts before a conditional window unions its inputs.
//! Only an actual CPU skip builds a new sealed source from these pieces.
use super::{Op, Recording};
use crate::{
    Error, Pipeline,
    footprint::Footprint,
    map::Mapping,
    program::{Positioned, shader_data::Receipt},
};
use std::{ops::Range, sync::Arc};

#[derive(Default)]
pub(crate) struct PredicatePieces(Vec<Piece>);

struct Piece {
    ops: Range<usize>,
    revision: u64,
    mappings: Vec<Arc<Mapping>>,
    footprint: Footprint,
    physical: Vec<Positioned>,
    pending: Vec<Pipeline>,
    uploads: Vec<Arc<Receipt>>,
}

impl Recording {
    /// A conditional draw and each intervening unconditional run must have
    /// independent logical inputs, including repeated bindings.
    pub fn cut_predicate_piece(&mut self) {
        let start = self
            .predicate_pieces
            .0
            .last()
            .map_or(0, |piece| piece.ops.end);
        let end = self.ops.len();
        if start == end {
            return;
        }
        self.upload_ids.clear();
        self.recent_mappings.clear();
        let mappings = self.used.drain().map(|(_, m)| m).collect();
        let footprint = self.footprint.take_piece();
        self.predicate_pieces.0.push(Piece {
            ops: start..end,
            revision: self.revision,
            mappings,
            footprint,
            physical: std::mem::take(&mut self.physical),
            pending: std::mem::take(&mut self.pending),
            uploads: std::mem::take(&mut self.uploads),
        });
    }

    pub fn join_predicate_pieces(&mut self) -> Result<(), Error> {
        if self.predicate_pieces.0.is_empty() {
            return Ok(());
        }
        self.cut_predicate_piece();
        let pieces = std::mem::take(&mut self.predicate_pieces);
        let mut total_physical = 0usize;
        let mut total_input = 0usize;
        let mut total_writes = 0usize;
        let mut max_mappings = 0usize;
        for piece in &pieces.0 {
            total_physical += piece.physical.len();
            let (i, w) = piece.footprint.piece_counts();
            total_input += i;
            total_writes += w;
            max_mappings = max_mappings.max(piece.mappings.len());
        }
        if total_physical != 0 {
            self.physical.reserve(total_physical);
        }
        self.footprint.reserve_pieces(total_input, total_writes);
        if self.used.capacity() < max_mappings {
            self.used.reserve(max_mappings);
        }
        for piece in &pieces.0 {
            piece.append(self, 0)?;
        }
        self.predicate_pieces = pieces;
        Ok(())
    }
}

impl Piece {
    fn append(&self, out: &mut Recording, removed: usize) -> Result<(), Error> {
        use std::collections::hash_map::Entry;
        out.revision = out.revision.min(self.revision);
        for mapping in &self.mappings {
            let ptr = Arc::as_ptr(mapping) as usize;
            if out.recent_mappings.contains(ptr) {
                continue;
            }
            match out.used.entry(mapping.start) {
                Entry::Vacant(entry) => {
                    entry.insert(mapping.clone());
                    out.recent_mappings.remember(ptr);
                }
                Entry::Occupied(entry) if Arc::ptr_eq(entry.get(), mapping) => {
                    out.recent_mappings.remember(ptr);
                }
                _ => return Err(Error::StaleMapping),
            }
        }
        out.footprint.append_piece(&self.footprint);
        if !self.physical.is_empty() {
            if removed == 0 {
                out.physical.extend(self.physical.iter().cloned());
            } else {
                out.physical
                    .extend(self.physical.iter().cloned().map(|mut row| {
                        row.index -= removed;
                        row
                    }));
            }
        }
        if !self.pending.is_empty() {
            for pipeline in &self.pending {
                if !out
                    .pending
                    .iter()
                    .any(|old| Arc::ptr_eq(&old.0, &pipeline.0))
                {
                    out.pending.push(pipeline.clone());
                }
            }
        }
        if !self.uploads.is_empty() {
            for receipt in &self.uploads {
                if out.upload_ids.insert(Arc::as_ptr(receipt) as usize) {
                    out.uploads.push(receipt.clone());
                }
            }
        }
        Ok(())
    }
}

impl PredicatePieces {
    pub(super) fn mappings_current(&self) -> bool {
        self.0
            .iter()
            .flat_map(|piece| &piece.mappings)
            .all(|mapping| mapping.current())
    }

    pub(crate) fn writes_raw(&self, start: u64, end: u64) -> bool {
        self.0.iter().flat_map(|piece| &piece.physical).any(|row| {
            let a = row.access;
            a.write && a.address < end && start < a.address + a.size
        })
    }

    pub(crate) fn project(
        &self,
        ops: &[Op],
        skip: &[Range<usize>],
        dst: &mut Recording,
    ) -> Result<(), Error> {
        if self.0.last().map_or(0, |piece| piece.ops.end) != ops.len() {
            return Err(Error::Invalid(
                "conditional source has no complete piece receipts",
            ));
        }
        let mut remaining_skip = skip;
        let mut total_ops = 0usize;
        let mut total_physical = 0usize;
        let mut total_input = 0usize;
        let mut total_writes = 0usize;
        let mut max_mappings = 0usize;
        for piece in &self.0 {
            if let [next, rest @ ..] = remaining_skip {
                if *next == piece.ops {
                    remaining_skip = rest;
                    continue;
                }
                if next.start < piece.ops.end {
                    return Err(Error::Invalid("predicate skip is not an original piece"));
                }
            }
            total_ops += piece.ops.len();
            total_physical += piece.physical.len();
            let (i, w) = piece.footprint.piece_counts();
            total_input += i;
            total_writes += w;
            max_mappings = max_mappings.max(piece.mappings.len());
        }
        if !remaining_skip.is_empty() {
            return Err(Error::Invalid("predicate skip has no original piece"));
        }
        if total_ops == 0 {
            return Ok(());
        }
        dst.ops.reserve(total_ops);
        if total_physical != 0 {
            dst.physical.reserve(total_physical);
        }
        dst.footprint.reserve_pieces(total_input, total_writes);
        if dst.used.capacity() < max_mappings {
            dst.used.reserve(max_mappings);
        }
        let mut skip = skip;
        for piece in &self.0 {
            if let [next, rest @ ..] = skip
                && *next == piece.ops
            {
                skip = rest;
                continue;
            }
            let removed = piece.ops.start - dst.ops.len();
            piece.append(dst, removed)?;
            dst.ops.extend(ops[piece.ops.clone()].iter().cloned());
        }
        Ok(())
    }
}
