//! Source address facts; runtime validates every candidate against queued owners.
use super::ScalarExpr;
use std::{collections::HashSet, mem::size_of, ops::Index, sync::Arc};

/// Stable command-local admission slot, independent of consumer displacement.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct GlobalHintKey {
    pub bank: u8,
    pub byte: u32,
    pub path: PointerPath,
}

impl GlobalHintKey {
    pub fn from_root(root: &GlobalRoot) -> Self {
        Self {
            bank: root.bank,
            byte: root.byte,
            path: root.path,
        }
    }

    /// Only the first congruence candidate is hinted. Other table entries keep
    /// ordinary directory lookup; this does not assert a singleton table.
    pub fn from_indexed_root(root: &IndexedGlobalRoot) -> Self {
        Self {
            bank: root.bank,
            byte: root.byte,
            path: root.path,
        }
    }
}

impl super::Analysis {
    /// Source candidates only, not execution, singleton or admission proofs.
    pub fn global_hint_candidates(&self) -> impl Iterator<Item = (u32, GlobalHintKey)> + '_ {
        self.global_roots
            .iter()
            .map(|root| (root.instruction, GlobalHintKey::from_root(root)))
            .chain(
                self.indexed_global_roots
                    .iter()
                    .map(|root| (root.instruction, GlobalHintKey::from_indexed_root(root))),
            )
    }

    /// Runtime and compiler must use exactly this slot order.
    pub fn global_hint_keys(&self) -> Vec<GlobalHintKey> {
        self.global_hint_candidates()
            .map(|(_, key)| key)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GlobalRoot {
    /// Native byte offset of the global consumer, excluding SPH.
    pub instruction: u32,
    /// A statically addressed 64-bit guest pointer in this constant bank.
    pub bank: u8,
    pub byte: u32,
    pub access: u32,
    pub path: PointerPath,
    pub extent: GlobalExtent,
}

pub const MAX_POINTER_DEPTH: usize = 4;

/// Exact signed offsets of source-proven 64-bit guest pointer loads. Runtime
/// follows only authoritative queued bytes/owners, never later CPU contents.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
pub struct PointerPath {
    pub offsets: [i32; MAX_POINTER_DEPTH],
    pub depth: u8,
}

impl PointerPath {
    pub fn pushed(mut self, offset: i32) -> Option<Self> {
        let slot = self.offsets.get_mut(usize::from(self.depth))?;
        *slot = offset;
        self.depth += 1;
        Some(self)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IndexedGlobalRoot {
    pub instruction: u32,
    pub bank: u8,
    /// First candidate byte (residue), strictly less than stride.
    pub byte: u32,
    /// Proven index congruence, not a guessed record layout.
    pub stride: u32,
    pub access: u32,
    pub path: PointerPath,
    pub extent: GlobalExtent,
}

/// Inclusive signed leaf displacement. Pointer-path hops remain exact.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct OffsetRange {
    pub min: i64,
    pub max: i64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GlobalExtent {
    pub displacement: Option<GlobalDisplacement>,
    pub bytes: u32,
}

/// A full-width pointer offset, adding scaled zero-extended U32 scalar terms.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct GlobalDisplacement {
    pub constant: i64,
    pub terms: ScalarTerms,
}

impl GlobalDisplacement {
    pub fn constant(value: i64) -> Self {
        Self {
            constant: value,
            terms: ScalarTerms::default(),
        }
    }
    pub fn shifted(mut self, offset: i64) -> Option<Self> {
        self.constant = self.constant.checked_add(offset)?;
        Some(self)
    }
    pub fn with_term(self, term: ScalarExpr) -> Option<Self> {
        self.with_scaled_term(term, 1)
    }

    /// Keep the wide multiply outside the scalar DAG, whose operators wrap at
    /// 32 bits. Checked evaluation retains carry into the pointer's high word.
    pub fn with_scaled_term(mut self, term: ScalarExpr, scale: u32) -> Option<Self> {
        if scale == 0 {
            return Some(self);
        }
        if let Some(value) = term.as_constant() {
            return self.shifted(i64::try_from(u64::from(value) * u64::from(scale)).ok()?);
        }
        if self.terms.len() == 4 {
            return None;
        }
        self.terms.push(term, scale);
        Some(self)
    }
    pub fn evaluate(
        &self,
        read: &mut impl FnMut(u8, u32) -> Option<u32>,
        groups: [u32; 3],
        local: [u32; 3],
    ) -> Option<OffsetRange> {
        self.evaluate_with(|term| term.eval(read, groups, local))
    }

    /// A command-local resolver may memoize repeated scalar terms. Its input
    /// authority and invocation domain must be identical for every cache hit.
    pub fn evaluate_with(
        &self,
        mut bounds: impl FnMut(&ScalarExpr) -> Option<(u32, u32)>,
    ) -> Option<OffsetRange> {
        let mut range = OffsetRange {
            min: self.constant,
            max: self.constant,
        };
        for (term, scale) in self.terms.scaled() {
            let (min, max) = bounds(term)?;
            if min > max {
                return None;
            }
            range.min = range
                .min
                .checked_add(i64::from(min).checked_mul(i64::from(scale))?)?;
            range.max = range
                .max
                .checked_add(i64::from(max).checked_mul(i64::from(scale))?)?;
        }
        Some(range)
    }
}

/// Shared immutable scalar terms, detached only by source-analysis writers.
#[derive(Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
pub struct ScalarTerms(Option<Arc<Vec<Term>>>);

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct Term {
    value: ScalarExpr,
    scale: u32,
}

impl Index<usize> for ScalarTerms {
    type Output = ScalarExpr;

    fn index(&self, index: usize) -> &Self::Output {
        &self.rows()[index].value
    }
}

impl ScalarTerms {
    fn rows(&self) -> &[Term] {
        self.0.as_deref().map_or(&[], Vec::as_slice)
    }

    pub fn len(&self) -> usize {
        self.rows().len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows().is_empty()
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = &ScalarExpr> {
        self.rows().iter().map(|term| &term.value)
    }

    pub fn scaled(&self) -> impl Iterator<Item = (&ScalarExpr, u32)> {
        self.rows().iter().map(|term| (&term.value, term.scale))
    }

    pub(crate) fn push(&mut self, value: ScalarExpr, scale: u32) {
        let term = Term { value, scale };
        if let Some(terms) = &mut self.0 {
            Arc::make_mut(terms).push(term);
        } else {
            self.0 = Some(Arc::new(vec![term]));
        }
    }

    pub(crate) fn replace(&mut self, index: usize, term: ScalarExpr) {
        Arc::make_mut(self.0.as_mut().expect("nonempty scalar terms"))[index].value = term;
    }

    pub(crate) fn retained_bytes(&self, visited: &mut HashSet<usize>) -> usize {
        let Some(terms) = &self.0 else {
            return 0;
        };
        if !visited.insert(Arc::as_ptr(terms) as usize) {
            return 0;
        }
        (size_of::<Vec<Term>>() + 2 * size_of::<usize>())
            .saturating_add(terms.capacity().saturating_mul(size_of::<Term>()))
    }
}
