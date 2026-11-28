//! Original resource receipts before a conditional window unions its inputs.
//! Ordered setters, CPU skips and real observation cuts use these same pieces.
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
            piece.append(self, piece.ops.start)?;
        }
        self.predicate_pieces = pieces;
        Ok(())
    }
}

impl Piece {
    fn append(&self, out: &mut Recording, to: usize) -> Result<(), Error> {
        use std::collections::btree_map::Entry;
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
        out.footprint
            .append_piece(&self.footprint, self.ops.start, to);
        out.physical
            .extend(self.physical.iter().cloned().map(|mut row| {
                row.index = row.index - self.ops.start + to;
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
            if !out.uploads.iter().any(|old| Arc::ptr_eq(old, receipt)) {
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

    pub(crate) fn project(
        &self,
        ops: &[Op],
        range: Range<usize>,
        mut skip: &[Range<usize>],
        dst: &mut Recording,
        retain: bool,
        mut before: impl FnMut(usize, &mut Recording) -> Result<(), Error>,
    ) -> Result<(), Error> {
        if self.0.last().map_or(0, |piece| piece.ops.end) != ops.len()
            || range.start > range.end
            || range.end > ops.len()
        {
            return Err(Error::Invalid(
                "conditional source has no complete piece receipts",
            ));
        }
        let first = self.0.partition_point(|p| p.ops.end <= range.start);
        for piece in self.0[first..]
            .iter()
            .take_while(|p| p.ops.start < range.end)
        {
            if piece.ops.start < range.start || piece.ops.end > range.end {
                return Err(Error::Invalid(
                    "predicate projection crosses an original piece",
                ));
            }
            before(piece.ops.start, dst)?;
            if let [next, rest @ ..] = skip {
                if *next == piece.ops {
                    skip = rest;
                    continue;
                }
                if next.start < piece.ops.end {
                    return Err(Error::Invalid("predicate skip is not an original piece"));
                }
            }
            piece.append(dst, dst.ops.len())?;
            dst.ops.extend(ops[piece.ops.clone()].iter().cloned());
            if retain {
                dst.cut_predicate_piece();
            }
        }
        if !skip.is_empty() {
            return Err(Error::Invalid("predicate skip has no original piece"));
        }
        before(range.end, dst)
    }
}
