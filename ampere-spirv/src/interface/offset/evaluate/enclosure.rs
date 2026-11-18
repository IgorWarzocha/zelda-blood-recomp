//! Total containment proofs independent of Cartesian domain cardinality.
use super::*;

impl ScalarEvaluator {
    pub(super) fn enclosure(&mut self, id: usize, budgeted: bool) -> Option<Bounds> {
        if let Some(bounds) = self.enclosed_ranges[id] {
            return bounds;
        }
        if budgeted {
            self.finite.work()?;
        }
        let bounds = self.compute_enclosure(id, budgeted);
        // An exhausted finite attempt must not turn an unfinished enclosure
        // into a cached unsupported result for the ordinary enclosing API.
        if bounds.is_some() || !budgeted || !self.finite.exhausted() {
            self.enclosed_ranges[id] = Some(bounds);
        }
        bounds
    }

    fn enclosed_variable(&mut self, id: usize, budgeted: bool) -> Option<Bounds> {
        if let Some(bounds) = self.enclosed_variables[id] {
            return bounds;
        }
        if budgeted {
            self.finite.work()?;
        }
        // Do not call variable_bounds here: a loop or first-active source can
        // itself own a large enumerated domain. Its enclosure is sufficient.
        let bounds = match self.plan.variables[id] {
            Variable::Builtin(builtin) => self.builtin(builtin),
            Variable::FirstActive(source)
            | Variable::Range {
                source: Some(source),
                ..
            } => self.enclosure(source, budgeted),
            Variable::Range { min, max, .. } => Some((min, max)),
            Variable::Select => Some((0, 1)),
        };
        if bounds.is_some() || !budgeted || !self.finite.exhausted() {
            self.enclosed_variables[id] = Some(bounds);
        }
        bounds
    }

    fn compute_enclosure(&mut self, id: usize, budgeted: bool) -> Option<Bounds> {
        match self.plan.nodes[id].operation {
            Operation::Constant(value) => Some((value, value)),
            Operation::Cbuf(slot) => self.words[slot]?.map(|value| (value, value)),
            Operation::Variable(variable) => self.enclosed_variable(variable, budgeted),
            Operation::Binary(op, a, b) => {
                let (a, b) = (self.enclosure(a, budgeted)?, self.enclosure(b, budgeted)?);
                if matches!(op, ScalarOp::Div | ScalarOp::Rem) && (b.0 == 0 || b.0 != b.1) {
                    return None;
                }
                Some(bounds(op, a, b))
            }
            Operation::Float(op, source) => {
                extrema::total_float(op, self.enclosure(source, budgeted)?)
            }
            Operation::Compare(cmp, signed, a, b) => {
                let (a, b) = (self.enclosure(a, budgeted)?, self.enclosure(b, budgeted)?);
                if a.0 == a.1 && b.0 == b.1 {
                    let value = comparison(cmp, signed, a.0, b.0);
                    Some((value, value))
                } else {
                    Some((0, 1))
                }
            }
            Operation::Select { yes, no, .. } => {
                let (yes, no) = (
                    self.enclosure(yes, budgeted)?,
                    self.enclosure(no, budgeted)?,
                );
                Some((yes.0.min(no.0), yes.1.max(no.1)))
            }
            Operation::Conditional { condition, yes, no } => {
                let condition = self.enclosure(condition, budgeted)?;
                if condition.1 == 0 {
                    self.enclosure(no, budgeted)
                } else if condition.0 > 0 {
                    self.enclosure(yes, budgeted)
                } else {
                    let (yes, no) = (
                        self.enclosure(yes, budgeted)?,
                        self.enclosure(no, budgeted)?,
                    );
                    Some((yes.0.min(no.0), yes.1.max(no.1)))
                }
            }
        }
    }
}
