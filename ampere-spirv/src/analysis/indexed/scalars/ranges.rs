//! Bounded scalar joins and edge constraints; relations never cross unknown phis.
use super::*;
use crate::decode::Guard;

pub(super) fn join(left: &Value, right: &Value) -> Value {
    let (left, right) = (left.as_ref()?, right.as_ref()?);
    let (Some(a), Some(b)) = (left.bounded_value(), right.bounded_value()) else {
        if left.contains_range() || right.contains_range() {
            return ScalarExpr::select(u32::MAX, left.clone(), right.clone())
                .and_then(ScalarExpr::envelope);
        }
        return None;
    };
    let range = (a.0.min(b.0), a.1.max(b.1));
    // A second expanding interval widens to top. Direct edge constraints still
    // bound admitted loop counters without iterating every possible U32 value.
    let range = if a.0 != a.1 && range != a {
        (0, u32::MAX)
    } else {
        range
    };
    Some(ScalarExpr::bounded(range.0, range.1))
}

impl State {
    pub(in super::super) fn pin_bounds(&mut self, bounds: &Self) {
        let old_values = self.current_values();
        for (value, bound) in self
            .registers
            .iter_mut()
            .zip(&bounds.registers)
            .chain(self.uniforms.iter_mut().zip(&bounds.uniforms))
        {
            if let Some((min, max)) = bound.as_ref().and_then(ScalarExpr::bounded_value)
                && min != max
                && (min, max) != (0, u32::MAX)
            {
                *value = Some(ScalarExpr::bounded(min, max));
            }
        }
        self.rebind_reached(&old_values);
    }

    pub(in super::super) fn forget_modified_ranges(&mut self, before: &Self) {
        let old_values = self.current_values();
        for (value, old) in self
            .registers
            .iter_mut()
            .zip(&before.registers)
            .chain(self.uniforms.iter_mut().zip(&before.uniforms))
        {
            if value != old && value.as_ref().is_some_and(ScalarExpr::contains_range) {
                *value = independent(value);
            }
        }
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
        self.rebind_reached(&old_values);
    }

    pub(in super::super) fn enter_block(&mut self) {
        for value in self.registers.iter_mut().chain(self.uniforms.iter_mut()) {
            if value.is_none() {
                *value = Some(ScalarExpr::bounded(0, u32::MAX));
            }
        }
    }

    pub(in super::super) fn edge(&mut self, branch: Option<(Guard, bool)>) {
        let old_values = self.current_values();
        if let Some((guard, truth)) = branch
            && let Some(condition) = self.predicate(guard)
        {
            self.assume_reached(condition.clone(), truth);
            for value in self.registers.iter_mut().chain(self.uniforms.iter_mut()) {
                if let Some(range) = value
                    .as_ref()
                    .and_then(|v| v.constrained_by(&condition, truth))
                {
                    *value = Some(ScalarExpr::bounded(range.0, range.1));
                }
            }
        }
        self.rebind_reached(&old_values);
    }
}

fn independent(value: &Value) -> Value {
    let value = value.as_ref()?;
    if let Some((min, max)) = value.static_range() {
        Some(ScalarExpr::bounded(min, max))
    } else {
        ScalarExpr::envelope(value.clone())
    }
}
