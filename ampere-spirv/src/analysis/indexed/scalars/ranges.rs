//! Bounded scalar joins and edge constraints; relations never cross unknown phis.
use super::*;
use crate::decode::Guard;

pub(super) fn merge_value(left: &Value, right: &Value) -> Option<Value> {
    if left.is_none()
        || left == right
        || left
            .as_ref()
            .zip(right.as_ref())
            .is_some_and(|(a, b)| a.same_envelope_domain(b))
    {
        return None;
    }
    let (Some(left), Some(right)) = (left.as_ref(), right.as_ref()) else {
        return Some(None);
    };
    if let (Some(a), Some(b)) = (left.bounded_value(), right.bounded_value()) {
        let range = (a.0.min(b.0), a.1.max(b.1));
        // A second expanding interval widens to top. Preserve the existing
        // value-name when its domain is unchanged, without allocating a
        // disposable Range DAG only to reject it after the join.
        let range = if a.0 != a.1 && range != a {
            (0, u32::MAX)
        } else {
            range
        };
        return (range != a).then(|| Some(ScalarExpr::bounded(range.0, range.1)));
    }
    let joined = if left.contains_range() || right.contains_range() {
        ScalarExpr::select(u32::MAX, left.clone(), right.clone()).and_then(ScalarExpr::envelope)
    } else {
        None
    };
    (left.bounded_value() != joined.as_ref().and_then(ScalarExpr::bounded_value)
        || joined.is_none()
        || joined.as_ref().is_some_and(|v| v.bounded_value().is_none()))
    .then_some(joined)
}

impl State {
    pub(in super::super) fn pin_bounds(&mut self, bounds: &Self) -> Rebinding {
        let old_values = self.current_values();
        pin(&mut self.registers, &bounds.registers);
        pin(&mut self.uniforms, &bounds.uniforms);
        self.rebind_reached(&old_values)
    }

    pub(in super::super) fn forget_modified_ranges(&mut self, before: &Self) -> Rebinding {
        let old_values = self.current_values();
        forget(&mut self.registers, &before.registers);
        forget(&mut self.uniforms, &before.uniforms);
        for (value, old) in self
            .predicates
            .iter_mut()
            .flatten()
            .zip(before.predicates.iter().flatten())
        {
            if value != old && value.as_ref().is_some_and(ScalarExpr::contains_range) {
                *value = None;
            }
        }
        self.rebind_reached(&old_values)
    }

    pub(in super::super) fn enter_block(&mut self) {
        let initialize = |_: usize, value: &Value| {
            value
                .is_none()
                .then(|| Some(ScalarExpr::bounded(0, u32::MAX)))
        };
        self.registers.update(initialize);
        self.uniforms.update(initialize);
    }

    pub(in super::super) fn edge(&mut self, guard: Guard, truth: bool) -> Rebinding {
        let Some(condition) = self.predicate(guard) else {
            return Rebinding::default();
        };
        let constraint = condition.unsigned_edge_constraint(truth);
        self.assume_reached(condition, truth);
        let Some((subject, min, max)) = constraint else {
            return Rebinding::default();
        };
        let old_values = self.current_values();
        let constrain = |_: usize, value: &Value| {
            value
                .as_ref()
                .is_some_and(|value| value.same_value(&subject))
                .then(|| Some(ScalarExpr::bounded(min, max)))
        };
        self.registers.update(constrain);
        self.uniforms.update(constrain);
        self.rebind_reached(&old_values)
    }
}

fn pin<const PAGES: usize>(values: &mut banks::Bank<PAGES>, bounds: &banks::Bank<PAGES>) {
    values.update(|index, _| {
        let (min, max) = bounds[index].as_ref()?.bounded_value()?;
        (min != max && (min, max) != (0, u32::MAX)).then(|| Some(ScalarExpr::bounded(min, max)))
    });
}

fn forget<const PAGES: usize>(values: &mut banks::Bank<PAGES>, before: &banks::Bank<PAGES>) {
    values.update_pairs(before, |value, old| {
        (value != old && value.as_ref().is_some_and(ScalarExpr::contains_range))
            .then(|| independent(value))
    });
}

fn independent(value: &Value) -> Value {
    let value = value.as_ref()?;
    if let Some((min, max)) = value.static_range() {
        Some(ScalarExpr::bounded(min, max))
    } else {
        ScalarExpr::envelope(value.clone())
    }
}
