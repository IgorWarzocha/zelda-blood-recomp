//! Dense, epoch-marked point execution: no maps or allocations per invocation.
use super::*;

impl ScalarEvaluator {
    pub(super) fn next_point(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            self.point_epochs.fill(0);
            self.epoch = 1;
        }
    }

    pub(super) fn point(&mut self, id: usize) -> Option<u32> {
        if self.point_epochs[id] == self.epoch {
            return Some(self.point_values[id]);
        }
        // A node's ordered dependency coordinates identify the same point even
        // when its caller enumerates a different Cartesian domain. CB words and
        // geometry are immutable for this session; independent choices have
        // distinct variable IDs. This table is not a whole-expression cache.
        let mut index = 0usize;
        let mut count = 1usize;
        for &variable in &self.plan.nodes[id].variables {
            let (min, max) = self.variable_ranges[variable]??;
            let offset = self.variable_values[variable].checked_sub(min)?;
            if offset > max - min {
                return None;
            }
            index = index.checked_add(usize::try_from(offset).ok()?.checked_mul(count)?)?;
            count =
                count.checked_mul(usize::try_from(u64::from(max) - u64::from(min) + 1).ok()?)?;
            if count > MAX_POINTS {
                return None;
            }
        }
        if self.point_tables[id].is_none() {
            self.point_tables[id] = Some(vec![None; count]);
        }
        if let Some(value) = self.point_tables[id].as_ref()?[index] {
            self.point_values[id] = value;
            self.point_epochs[id] = self.epoch;
            return Some(value);
        }
        let value = match self.plan.nodes[id].operation {
            Operation::Constant(value) => value,
            Operation::Cbuf(slot) => self.words[slot]??,
            Operation::Variable(variable) => self.variable_values[variable],
            Operation::Binary(op, a, b) => exact(op, self.point(a)?, self.point(b)?),
            Operation::Float(op, source) => unary(op, self.point(source)?)?,
            Operation::Compare(cmp, signed, a, b) => {
                comparison(cmp, signed, self.point(a)?, self.point(b)?)
            }
            Operation::Select { variable, yes, no } => {
                self.point(if self.variable_values[variable] == 0 {
                    no
                } else {
                    yes
                })?
            }
            Operation::Conditional { condition, yes, no } => {
                let choice = self.point(condition)?;
                self.point(if choice == 0 { no } else { yes })?
            }
        };
        self.point_values[id] = value;
        self.point_epochs[id] = self.epoch;
        self.point_tables[id].as_mut()?[index] = Some(value);
        Some(value)
    }
}
