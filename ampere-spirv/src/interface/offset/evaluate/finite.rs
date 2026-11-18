//! Bounded value sets for sparse selectors, not Cartesian invocation domains.
use super::*;
use std::sync::Arc;

const MAX_VALUES: usize = 64;
const MAX_WORK: usize = 65_536;

pub(super) struct Values {
    pub entries: Vec<Option<Option<Arc<[u32]>>>>,
    remaining: usize,
}

impl Default for Values {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            remaining: MAX_WORK,
        }
    }
}

impl Values {
    pub(super) fn work(&mut self) -> Option<()> {
        self.remaining = self.remaining.checked_sub(1)?;
        Some(())
    }

    pub(super) fn exhausted(&self) -> bool {
        self.remaining == 0
    }

    fn insert(&mut self, values: &mut Vec<u32>, value: impl FnOnce() -> Option<u32>) -> Option<()> {
        self.work()?;
        let value = value()?;
        if let Err(at) = values.binary_search(&value) {
            if values.len() == MAX_VALUES {
                return None;
            }
            values.insert(at, value);
        }
        Some(())
    }
}

impl ScalarEvaluator {
    pub(super) fn finite_node(&mut self, id: usize) -> Option<Arc<[u32]>> {
        if let Some(values) = &self.finite.entries[id] {
            return values.clone();
        }
        self.finite.work()?;
        let values = self
            .compute_finite(id)
            .or_else(|| {
                // Recover at this node so a wide comparison or masked index
                // can still select a sparse set of distant parent values.
                let (min, max) = self.finite_enclosure(id)?;
                self.finite_range(min, max)
            })
            .map(Arc::from);
        self.finite.entries[id] = Some(values.clone());
        values
    }

    fn finite_enclosure(&mut self, id: usize) -> Option<Bounds> {
        self.prepare_enclosure();
        self.enclosure(id, true)
    }

    fn finite_range(&mut self, min: u32, max: u32) -> Option<Vec<u32>> {
        let size = u64::from(max).checked_sub(u64::from(min))? + 1;
        if size > MAX_VALUES as u64 {
            return None;
        }
        let mut values = Vec::with_capacity(size as usize);
        for value in min..=max {
            self.finite.insert(&mut values, || Some(value))?;
        }
        Some(values)
    }

    fn finite_variable(&mut self, id: usize) -> Option<Vec<u32>> {
        match self.plan.variables[id] {
            Variable::Builtin(builtin) => {
                // Graphics has no dispatch geometry, but guest lane IDs still
                // lie in 0..32, including on wave64. A complete candidate set
                // may include inactive lanes. Keep the exact-domain evaluator
                // dependent on geometry, where reachable extrema matter.
                let (min, max) = self
                    .builtin(builtin)
                    .or_else(|| matches!(builtin, ScalarBuiltin::Lane).then_some((0, 31)))?;
                self.finite_range(min, max)
            }
            Variable::FirstActive(source) => Some(self.finite_node(source)?.to_vec()),
            Variable::Range {
                source: Some(source),
                ..
            } => {
                let source = self.finite_node(source)?;
                // A CFG envelope forgets source correlation and includes every
                // intermediate integer, unlike a selected first-active value.
                self.finite_range(*source.first()?, *source.last()?)
            }
            Variable::Range { min, max, .. } => self.finite_range(min, max),
            Variable::Select => Some(vec![0, 1]),
        }
    }

    fn finite_union(&mut self, a: usize, b: usize) -> Option<Vec<u32>> {
        let a = self.finite_node(a)?;
        let b = self.finite_node(b)?;
        let mut values = Vec::new();
        for &value in a.iter().chain(b.iter()) {
            self.finite.insert(&mut values, || Some(value))?;
        }
        Some(values)
    }

    fn compute_finite(&mut self, id: usize) -> Option<Vec<u32>> {
        match self.plan.nodes[id].operation {
            Operation::Constant(value) => Some(vec![value]),
            Operation::Cbuf(slot) => Some(vec![self.words[slot]??]),
            Operation::Variable(variable) => self.finite_variable(variable),
            Operation::Binary(op, a, b) => {
                let a = self.finite_node(a)?;
                let b = self.finite_node(b)?;
                if matches!(op, ScalarOp::Div | ScalarOp::Rem) && b.contains(&0) {
                    return None;
                }
                let mut values = Vec::new();
                for &a in a.iter() {
                    for &b in b.iter() {
                        self.finite.insert(&mut values, || Some(exact(op, a, b)))?;
                    }
                }
                Some(values)
            }
            Operation::Float(op, source) => {
                let source = self.finite_node(source)?;
                let mut values = Vec::new();
                for &value in source.iter() {
                    self.finite.insert(&mut values, || unary(op, value))?;
                }
                Some(values)
            }
            Operation::Compare(cmp, signed, a, b) => {
                let a = self.finite_node(a)?;
                let b = self.finite_node(b)?;
                let mut values = Vec::new();
                for &a in a.iter() {
                    for &b in b.iter() {
                        self.finite
                            .insert(&mut values, || Some(comparison(cmp, signed, a, b)))?;
                    }
                }
                Some(values)
            }
            Operation::Select { yes, no, .. } => self.finite_union(yes, no),
            Operation::Conditional { condition, yes, no } => {
                let condition = self
                    .finite_node(condition)
                    .map(|values| (values[0], values[values.len() - 1]))
                    .or_else(|| self.finite_enclosure(condition))?;
                if condition.1 == 0 {
                    Some(self.finite_node(no)?.to_vec())
                } else if condition.0 > 0 {
                    Some(self.finite_node(yes)?.to_vec())
                } else {
                    self.finite_union(yes, no)
                }
            }
        }
    }
}
