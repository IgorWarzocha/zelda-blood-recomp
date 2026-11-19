//! Operation-owned logical windows and current physical mapping preparation.
use super::*;
use crate::native::asynchronous::StorageFailures;

#[derive(Clone, Copy, Default)]
pub(super) struct Facts {
    pub unresolved: u32,
    pub candidates: u64,
    pub proof_counts: [u64; 6],
    pub narrowed: [u64; 3],
}

pub(super) struct Plan {
    pub facts: Facts,
    pub bindings: Vec<bindings::Binding>,
    pub hints: hints::Candidates,
    pub mapping: u64,
    pub disjoint: bool,
    pub(super) parts: u64,
}

impl Plan {
    pub(super) fn tape_readable(&self) -> bool {
        self.disjoint
            && self.facts.unresolved == 0
            && self
                .bindings
                .iter()
                .all(|binding| binding.start_checked && binding.access == n::ACCESS_READ)
    }

    pub(super) fn same_tape_reads(&self, other: &Self) -> bool {
        self.mapping == other.mapping
            && *self.hints == *other.hints
            && self.bindings.len() == other.bindings.len()
            && self
                .bindings
                .iter()
                .zip(&other.bindings)
                .all(|(a, b)| a.same_tape_read(b))
    }

    pub(super) fn finish(
        runtime: &Runtime,
        failures: &StorageFailures,
        mut ranges: Vec<(Range, u32)>,
        hints: Hints<'_>,
        facts: Facts,
    ) -> Result<Self, Error> {
        Self::deduplicate(&mut ranges);
        let (bindings, parts, mapping) = bindings::coalesced(runtime, failures, ranges)?;
        Ok(Self::mapped(facts, hints, bindings, parts, mapping))
    }

    pub(super) fn finish_prepared(
        runtime: &Runtime,
        failures: &StorageFailures,
        mut ranges: Vec<(Range, u32)>,
        hints: Hints<'_>,
        facts: Facts,
        retained: Vec<bindings::Binding>,
        mapping: u64,
        retained_parts: u64,
    ) -> Result<Option<Self>, Error> {
        Self::deduplicate(&mut ranges);
        let Some((bindings, parts, mapping)) =
            bindings::with_prepared(runtime, failures, ranges, retained, Some(mapping))?
        else {
            return Ok(None);
        };
        Ok(Some(Self::mapped(
            facts,
            hints,
            bindings,
            parts.saturating_add(retained_parts),
            mapping,
        )))
    }

    fn mapped(
        facts: Facts,
        hints: Hints<'_>,
        bindings: Vec<bindings::Binding>,
        parts: u64,
        mapping: u64,
    ) -> Self {
        let disjoint = bindings.windows(2).all(|pair| {
            pair[0]
                .range
                .address
                .checked_add(pair[0].range.size)
                .is_some_and(|end| end <= pair[1].range.address)
        });
        Self {
            facts,
            bindings,
            hints: hints.into_candidates(),
            mapping,
            disjoint,
            parts,
        }
    }

    pub(super) fn deduplicate(ranges: &mut Vec<(Range, u32)>) {
        // Every original window keeps its unavailable witness and complete
        // mapping check. Dedup changes neither permissions nor the union.
        ranges.sort_unstable_by_key(|(range, _)| (range.address, range.size));
        ranges.dedup_by(|(range, access), (previous, permissions)| {
            if range.address == previous.address && range.size == previous.size {
                *permissions |= *access;
                true
            } else {
                false
            }
        });
    }
}

impl Plan {
    pub(super) fn record(
        &self,
        source: [u8; 32],
        serial: u64,
        analysis: &n::Analysis,
        bound: (u64, u64),
        written: &[(u64, u64, u64)],
    ) {
        images::record_root_proofs(
            source,
            serial,
            analysis.unresolved_global_access,
            self.facts.candidates,
            self.facts.proof_counts[0],
            self.facts.proof_counts[1],
            self.facts.proof_counts[2],
            self.facts.proof_counts[3],
            self.facts.proof_counts[4],
            self.facts.proof_counts[5],
            self.facts.narrowed,
            [self.parts, self.bindings.len() as u64],
        );
        images::record_buffer_admission(
            source,
            serial,
            analysis.global_access,
            self.facts.unresolved,
            bound.0,
            bound.1,
            written.len() as u64,
            written
                .iter()
                .fold(0u64, |bytes, binding| bytes.saturating_add(binding.2)),
        );
    }
}
