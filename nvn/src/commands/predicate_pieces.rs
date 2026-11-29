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
        self.predicate_pieces.0.push(Piece {
            ops: start..end,
            revision: self.revision,
            mappings: std::mem::take(&mut self.used).into_values().collect(),
            footprint: std::mem::take(&mut self.footprint).into_piece(),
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
            match out.used.entry(mapping.start) {
                Entry::Vacant(entry) => {
                    entry.insert(mapping.clone());
                }
                Entry::Occupied(entry) if Arc::ptr_eq(entry.get(), mapping) => {}
                _ => return Err(Error::StaleMapping),
            }
        }
        out.footprint.append_piece(&self.footprint);
        out.physical
            .extend(self.physical.iter().cloned().map(|mut row| {
                row.index -= removed;
                row
            }));
        for pipeline in &self.pending {
            if !out
                .pending
                .iter()
                .any(|old| Arc::ptr_eq(&old.0, &pipeline.0))
            {
                out.pending.push(pipeline.clone());
            }
        }
        for receipt in &self.uploads {
            if out.upload_ids.insert(Arc::as_ptr(receipt) as usize) {
                out.uploads.push(receipt.clone());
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
        mut skip: &[Range<usize>],
        dst: &mut Recording,
    ) -> Result<(), Error> {
        if self.0.last().map_or(0, |piece| piece.ops.end) != ops.len() {
            return Err(Error::Invalid(
                "conditional source has no complete piece receipts",
            ));
        }
        for piece in &self.0 {
            if let [next, rest @ ..] = skip {
                if *next == piece.ops {
                    skip = rest;
                    continue;
                }
                if next.start < piece.ops.end {
                    return Err(Error::Invalid("predicate skip is not an original piece"));
                }
            }
            let removed = piece.ops.start - dst.ops.len();
            piece.append(dst, removed)?;
            dst.ops.extend(ops[piece.ops.clone()].iter().cloned());
        }
        if !skip.is_empty() {
            return Err(Error::Invalid("predicate skip has no original piece"));
        }
        Ok(())
    }
}
