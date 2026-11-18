//! Dense, epoch-marked point execution: no maps or allocations per invocation.
use super::*;

pub(super) enum Cache {
    Dense(Table),
    Oversized,
    Deferred,
}

pub(super) struct Table {
    axes: Vec<(usize, u32, usize)>,
    values: Vec<Option<u32>>,
}

impl ScalarEvaluator {
    pub(super) fn next_point(&mut self) {
        self.streaming.start_point();
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            self.point_epochs.fill(0);
            self.epoch = 1;
        }
    }

    pub(super) fn point<const CACHE: bool>(&mut self, id: usize) -> Option<u32> {
        if !self.streaming.visit() {
            return None;
        }
        if self.point_epochs[id] == self.epoch {
            return Some(self.point_values[id]);
        }
        let operation = self.plan.nodes[id].operation;
        let terminal = match operation {
            Operation::Constant(value) => Some(value),
            Operation::Cbuf(slot) => Some(self.words[slot]??),
            Operation::Variable(variable) => Some(self.variable_values[variable]),
            _ => None,
        };
        if let Some(value) = terminal {
            self.point_values[id] = value;
            self.point_epochs[id] = self.epoch;
            return Some(value);
        }
        let index = if CACHE { self.point_index(id)? } else { None };
        if let Some(index) = index {
            let Some(Cache::Dense(table)) = self.point_tables[id].as_ref() else {
                return None;
            };
            if let Some(value) = table.values[index] {
                self.point_values[id] = value;
                self.point_epochs[id] = self.epoch;
                return Some(value);
            }
        }
        let value = match operation {
            Operation::Constant(value) => value,
            Operation::Cbuf(slot) => self.words[slot]??,
            Operation::Variable(variable) => self.variable_values[variable],
            Operation::Binary(op, a, b) => {
                exact(op, self.point::<CACHE>(a)?, self.point::<CACHE>(b)?)
            }
            Operation::Float(op, source) => unary(op, self.point::<CACHE>(source)?)?,
            Operation::Compare(cmp, signed, a, b) => comparison(
                cmp,
                signed,
                self.point::<CACHE>(a)?,
                self.point::<CACHE>(b)?,
            ),
            Operation::Select { variable, yes, no } => {
                self.point::<CACHE>(if self.variable_values[variable] == 0 {
                    no
                } else {
                    yes
                })?
            }
            Operation::Conditional { condition, yes, no } => {
                let choice = self.point::<CACHE>(condition)?;
                self.point::<CACHE>(if choice == 0 { no } else { yes })?
            }
        };
        self.point_values[id] = value;
        self.point_epochs[id] = self.epoch;
        if let Some(index) = index {
            let Some(Cache::Dense(table)) = self.point_tables[id].as_mut() else {
                return None;
            };
            table.values[index] = Some(value);
        }
        Some(value)
    }

    fn point_index(&mut self, id: usize) -> Option<Option<usize>> {
        // Geometry and variable bounds are immutable throughout this evaluator.
        // A streamed node keeps the epoch cache but no Cartesian value vector.
        match self.point_tables[id].as_ref() {
            Some(Cache::Dense(_)) => {}
            Some(Cache::Oversized) => return Some(None),
            Some(Cache::Deferred) if self.streaming.active() => return Some(None),
            _ => {
                let mut count = 1usize;
                let variables = self.plan.variables(id);
                let mut axes = Vec::with_capacity(variables.len());
                for &variable in variables.iter() {
                    let (min, max) = self.variable_ranges[variable]??;
                    let width = u64::from(max) - u64::from(min) + 1;
                    if width > (MAX_POINTS / count) as u64 {
                        self.point_tables[id] = Some(Cache::Oversized);
                        return Some(None);
                    }
                    axes.push((variable, min, count));
                    count *= width as usize;
                }
                if !self.streaming.reserve_table(count) {
                    self.point_tables[id] = Some(Cache::Deferred);
                    return Some(None);
                }
                self.point_tables[id] = Some(Cache::Dense(Table {
                    axes,
                    values: vec![None; count],
                }));
            }
        }
        let Some(Cache::Dense(table)) = self.point_tables[id].as_ref() else {
            return None;
        };
        // All point callers assign coordinates from those admitted domains.
        // A child's axes are a subset of its caller's correlated coordinates.
        let index = table
            .axes
            .iter()
            .map(|&(variable, min, stride)| {
                (self.variable_values[variable] - min) as usize * stride
            })
            .sum();
        (index < table.values.len()).then_some(Some(index))
    }
}
