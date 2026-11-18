//! Skip enumeration only when real points witness both conservative extrema.
use super::*;

impl ScalarEvaluator {
    pub(super) fn witnessed_bounds(
        &mut self,
        id: usize,
        domains: &[(usize, u32, u64)],
    ) -> Option<Bounds> {
        let varying = domains.iter().filter(|domain| domain.2 > 1).count();
        if varying > 6 {
            return None;
        }
        let bounds = self.total_interval(id)?;
        let corners = 1usize << varying;
        let mut reached = (u32::MAX, 0);
        for ordinal in 0..corners {
            // Try the all-low and all-high points first. Common monotone
            // offsets establish both extrema with just these two witnesses.
            let corner = if ordinal == 0 {
                0
            } else if ordinal == 1 {
                corners - 1
            } else {
                ordinal - 1
            };
            let mut bit = 0;
            for &(variable, min, count) in domains {
                let high = count > 1 && corner & (1 << bit) != 0;
                self.variable_values[variable] = min + if high { (count - 1) as u32 } else { 0 };
                bit += usize::from(count > 1);
            }
            self.next_point();
            // The bounded probe shares DAG results within this point but does
            // not allocate full Cartesian tables merely to check a corner.
            let value = self.point::<false>(id)?;
            reached.0 = reached.0.min(value);
            reached.1 = reached.1.max(value);
            if reached == bounds {
                return Some(bounds);
            }
        }
        None
    }

    fn total_interval(&mut self, id: usize) -> Option<Bounds> {
        if let Some(bounds) = self.total_ranges[id] {
            return bounds;
        }
        let bounds = self.compute_total_interval(id);
        self.total_ranges[id] = Some(bounds);
        bounds
    }

    fn compute_total_interval(&mut self, id: usize) -> Option<Bounds> {
        match self.plan.nodes[id].operation {
            Operation::Constant(value) => Some((value, value)),
            Operation::Cbuf(slot) => self.words[slot]?.map(|value| (value, value)),
            Operation::Variable(variable) => self.variable_bounds(variable),
            Operation::Binary(op, a, b) => {
                let (a, b) = (self.total_interval(a)?, self.total_interval(b)?);
                if matches!(op, ScalarOp::Div | ScalarOp::Rem) && (b.0 == 0 || b.0 != b.1) {
                    return None;
                }
                Some(bounds(op, a, b))
            }
            Operation::Float(op, source) => total_float(op, self.total_interval(source)?),
            Operation::Compare(cmp, signed, a, b) => {
                let (a, b) = (self.total_interval(a)?, self.total_interval(b)?);
                if a.0 == a.1 && b.0 == b.1 {
                    let value = comparison(cmp, signed, a.0, b.0);
                    Some((value, value))
                } else {
                    Some((0, 1))
                }
            }
            Operation::Select { yes, no, .. } => {
                let (yes, no) = (self.total_interval(yes)?, self.total_interval(no)?);
                Some((yes.0.min(no.0), yes.1.max(no.1)))
            }
            Operation::Conditional { condition, yes, no } => {
                let condition = self.total_interval(condition)?;
                if condition.1 == 0 {
                    self.total_interval(no)
                } else if condition.0 > 0 {
                    self.total_interval(yes)
                } else {
                    let (yes, no) = (self.total_interval(yes)?, self.total_interval(no)?);
                    Some((yes.0.min(no.0), yes.1.max(no.1)))
                }
            }
        }
    }
}

pub(super) fn total_float(op: FloatOp, input: Bounds) -> Option<Bounds> {
    let (low, high) = input;
    if low == high {
        return unary(op, low).map(|value| (value, value));
    }
    if op == FloatOp::SignedAbs {
        return Some(if high <= i32::MAX as u32 {
            (low, high)
        } else if low > i32::MAX as u32 {
            (high.wrapping_neg(), low.wrapping_neg())
        } else {
            (0, 0x80000000)
        });
    }
    let result = (unary(op, low)?, unary(op, high)?);
    // Endpoint success alone cannot hide unsupported interior floats. In
    // particular, zero-to-normal ranges include rejected denormal operands.
    let total = match op {
        FloatOp::IntToFloatRz { signed } => !signed || high <= i32::MAX as u32,
        FloatOp::FloatToIntRz { .. } => high <= 0x7f7fffff,
        FloatOp::Multiply { .. } => {
            low >= 0x00800000 && high <= 0x7f7fffff && (result.0 >= 0x00800000 || result.1 == 0)
        }
        FloatOp::SignedAbs => unreachable!(),
    };
    (total && result.0 <= result.1).then_some(result)
}
