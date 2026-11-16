//! Correlated bounded domains, memoized across every term of one command.
use super::*;

impl ScalarEvaluator {
    pub(super) fn domain(&mut self, id: usize) -> Option<Bounds> {
        if let Some(bounds) = self.ranges[id] {
            return bounds;
        }
        let bounds = self.enumerate(id);
        self.ranges[id] = Some(bounds);
        bounds
    }

    fn enumerate(&mut self, id: usize) -> Option<Bounds> {
        let variables = self.plan.nodes[id].variables.clone();
        let mut domains = Vec::with_capacity(variables.len());
        let mut combinations = Some(1u64);
        for variable in variables {
            let (min, max) = self.variable_bounds(variable)?;
            let count = u64::from(max) - u64::from(min) + 1;
            combinations = combinations
                .and_then(|n| n.checked_mul(count))
                .filter(|&n| n <= streaming::MAX_DOMAIN_POINTS);
            domains.push((variable, min, count));
        }
        let Some(combinations) = combinations else {
            return self.interval(id);
        };
        let extended = combinations > MAX_POINTS as u64;
        if extended {
            // The larger proof is limited to immutable geometry. A Range's
            // source remains only its envelope; its variable stays independent.
            if !self.plan.nodes[id].words.is_empty() || !self.streaming.begin(combinations) {
                return self.interval(id);
            }
        }
        let result = self.enumerate_points(id, &domains, combinations);
        if extended && self.streaming.finish(result.is_some()) {
            // A partly visited domain never proves an extremum. Valid cached
            // subnode values may survive, but discard the partial root result.
            return self.interval(id);
        }
        result
    }

    fn enumerate_points(
        &mut self,
        id: usize,
        domains: &[(usize, u32, u64)],
        combinations: u64,
    ) -> Option<Bounds> {
        if combinations > 64 {
            if let Some(bounds) = self.witnessed_bounds(id, domains) {
                return Some(bounds);
            }
            if self.streaming.exhausted() {
                return None;
            }
        }
        for &(variable, min, _) in domains {
            self.variable_values[variable] = min;
        }
        let mut result = (u32::MAX, 0);
        for _ in 0..combinations {
            self.next_point();
            let value = self.point::<true>(id)?;
            result.0 = result.0.min(value);
            result.1 = result.1.max(value);
            // Preserve the original mixed-radix order without dividing every
            // coordinate for every point. Only the carried digits change.
            for &(variable, min, count) in domains {
                let current = self.variable_values[variable];
                if u64::from(current - min) + 1 < count {
                    self.variable_values[variable] = current + 1;
                    break;
                }
                self.variable_values[variable] = min;
            }
        }
        Some(result)
    }

    fn interval(&mut self, id: usize) -> Option<Bounds> {
        match self.plan.nodes[id].operation {
            Operation::Constant(value) => Some((value, value)),
            Operation::Cbuf(slot) => self.words[slot]?.map(|value| (value, value)),
            Operation::Variable(variable) => self.variable_bounds(variable),
            Operation::Binary(op, a, b) => Some(bounds(op, self.domain(a)?, self.domain(b)?)),
            Operation::Float(FloatOp::SignedAbs, source) => {
                let (low, high) = self.domain(source)?;
                Some(if high <= i32::MAX as u32 {
                    (low, high)
                } else if low > i32::MAX as u32 {
                    (high.wrapping_neg(), low.wrapping_neg())
                } else {
                    (0, 0x80000000)
                })
            }
            Operation::Float(op, source) => {
                let (low, high) = self.domain(source)?;
                let result = (unary(op, low)?, unary(op, high)?);
                (result.0 <= result.1).then_some(result)
            }
            Operation::Compare(cmp, signed, a, b) => {
                let (a, b) = (self.domain(a)?, self.domain(b)?);
                if a.0 == a.1 && b.0 == b.1 {
                    let value = comparison(cmp, signed, a.0, b.0);
                    Some((value, value))
                } else {
                    Some((0, 1))
                }
            }
            Operation::Select { yes, no, .. } => {
                let (yes, no) = (self.domain(yes)?, self.domain(no)?);
                Some((yes.0.min(no.0), yes.1.max(no.1)))
            }
            Operation::Conditional { condition, yes, no } => {
                let condition = self.domain(condition)?;
                if condition.1 == 0 {
                    self.domain(no)
                } else if condition.0 > 0 {
                    self.domain(yes)
                } else {
                    let (yes, no) = (self.domain(yes)?, self.domain(no)?);
                    Some((yes.0.min(no.0), yes.1.max(no.1)))
                }
            }
        }
    }
}
