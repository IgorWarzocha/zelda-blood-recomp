//! Correlated evaluation of bounded real dispatch domains, with interval widening.
use super::*;
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Variable {
    Builtin(ScalarBuiltin),
    Range(usize),
    FirstActive(ScalarExpr),
    Select(ScalarExpr),
}

struct Environment<'a, F> {
    read: &'a mut F,
    cbuf: BTreeMap<(u8, u32), Option<u32>>,
    groups: [u32; 3],
    local: [u32; 3],
    points: HashMap<usize, u32>,
    ranges: HashMap<usize, Option<(u32, u32)>>,
}

fn identity(expr: &ScalarExpr) -> usize {
    Arc::as_ptr(&expr.node) as usize
}

pub(super) fn unary(op: FloatOp, bits: u32) -> Option<u32> {
    match op {
        FloatOp::SignedAbs => Some((bits as i32).wrapping_abs() as u32),
        FloatOp::IntToFloatRz { signed } => {
            if signed && bits > i32::MAX as u32 {
                return None;
            }
            let mut value = bits as f32;
            if f64::from(value) > f64::from(bits) {
                value = f32::from_bits(value.to_bits() - 1);
            }
            Some(value.to_bits())
        }
        FloatOp::Multiply { factor } => {
            let value = f32::from_bits(bits);
            if value.is_sign_negative()
                || !value.is_finite()
                || (value != 0.0 && !value.is_normal())
            {
                return None;
            }
            let product = value * f32::from_bits(factor);
            if !product.is_finite() || (product != 0.0 && !product.is_normal()) {
                return None;
            }
            Some(product.to_bits())
        }
        FloatOp::FloatToIntRz { signed, flush } => {
            let value = f32::from_bits(bits);
            if !value.is_finite() || value < 0.0 {
                return None;
            }
            if flush && value < f32::MIN_POSITIVE {
                return Some(0);
            }
            let top = if signed { i32::MAX as u32 } else { u32::MAX };
            Some((value as u32).min(top))
        }
    }
}

impl<F: FnMut(u8, u32) -> Option<u32>> Environment<'_, F> {
    fn read(&mut self, bank: u8, byte: u32) -> Option<u32> {
        if let Some(value) = self.cbuf.get(&(bank, byte)) {
            return *value;
        }
        let value = (self.read)(bank, byte);
        self.cbuf.insert((bank, byte), value);
        value
    }

    fn builtin(&self, builtin: ScalarBuiltin) -> Option<(u32, u32)> {
        if self.groups.contains(&0) || self.local.contains(&0) {
            return None;
        }
        let max = match builtin {
            ScalarBuiltin::Lane => {
                self.local
                    .iter()
                    .try_fold(1u32, |a, &b| a.checked_mul(b))?
                    .min(32)
                    - 1
            }
            ScalarBuiltin::Local(axis) => *self.local.get(usize::from(axis))? - 1,
            ScalarBuiltin::Group(axis) => *self.groups.get(usize::from(axis))? - 1,
            ScalarBuiltin::Global(axis) => self
                .groups
                .get(usize::from(axis))?
                .checked_mul(*self.local.get(usize::from(axis))?)?
                .checked_sub(1)?,
        };
        Some((0, max))
    }

    fn interval(&mut self, expr: &ScalarExpr) -> Option<(u32, u32)> {
        match &*expr.node {
            Node::Constant(v) => Some((*v, *v)),
            Node::Range(range) => {
                if let Some(source) = &range.source {
                    self.domain(source)
                } else {
                    Some((range.min, range.max))
                }
            }
            Node::Cbuf { bank, byte } => self.read(*bank, *byte).map(|v| (v, v)),
            Node::Builtin(builtin) => self.builtin(*builtin),
            Node::FirstActive { source, .. } => self.interval(source),
            Node::Select { yes, no, .. } => {
                let yes = self.interval(yes)?;
                let no = self.interval(no)?;
                Some((yes.0.min(no.0), yes.1.max(no.1)))
            }
            Node::Compare { cmp, signed, a, b } => {
                let a = self.interval(a)?;
                let b = self.interval(b)?;
                if a.0 == a.1 && b.0 == b.1 {
                    let value = comparison(*cmp, *signed, a.0, b.0);
                    Some((value, value))
                } else {
                    Some((0, 1))
                }
            }
            Node::Conditional { condition, yes, no } => {
                let cond = self.interval(condition)?;
                if cond.1 == 0 {
                    self.interval(no)
                } else if cond.0 > 0 {
                    self.interval(yes)
                } else {
                    let yes = self.interval(yes)?;
                    let no = self.interval(no)?;
                    Some((yes.0.min(no.0), yes.1.max(no.1)))
                }
            }
            Node::Binary(op, a, b) => Some(bounds(*op, self.domain(a)?, self.domain(b)?)),
            Node::Float(FloatOp::SignedAbs, source) => {
                let (low, high) = self.interval(source)?;
                Some(if high <= i32::MAX as u32 {
                    (low, high)
                } else if low > i32::MAX as u32 {
                    (high.wrapping_neg(), low.wrapping_neg())
                } else {
                    (0, 0x80000000)
                })
            }
            Node::Float(op, source) => {
                let (low, high) = self.interval(source)?;
                let result = (unary(*op, low)?, unary(*op, high)?);
                // These qualified operations are monotonic on positive finite
                // domains, including +0; exceptional or negative inputs fail.
                (result.0 <= result.1).then_some(result)
            }
        }
    }

    fn variables(
        &mut self,
        expr: &ScalarExpr,
        result: &mut BTreeMap<Variable, (u32, u32)>,
        visited: &mut BTreeSet<usize>,
    ) -> Option<()> {
        if !visited.insert(identity(expr)) {
            return Some(());
        }
        match &*expr.node {
            Node::Constant(_) => {}
            Node::Range(range) => {
                let bounds = if let Some(source) = &range.source {
                    self.domain(source)?
                } else {
                    (range.min, range.max)
                };
                result.insert(Variable::Range(identity(expr)), bounds);
            }
            Node::Cbuf { bank, byte } => {
                self.read(*bank, *byte)?;
            }
            Node::Builtin(builtin) => {
                result.insert(Variable::Builtin(*builtin), self.builtin(*builtin)?);
            }
            Node::FirstActive { source, .. } => {
                result.insert(Variable::FirstActive(expr.clone()), self.interval(source)?);
            }
            Node::Select { yes, no, .. } => {
                result.insert(Variable::Select(expr.clone()), (0, 1));
                self.variables(yes, result, visited)?;
                self.variables(no, result, visited)?;
            }
            Node::Compare { a, b, .. } => {
                self.variables(a, result, visited)?;
                self.variables(b, result, visited)?;
            }
            Node::Conditional { condition, yes, no } => {
                self.variables(condition, result, visited)?;
                self.variables(yes, result, visited)?;
                self.variables(no, result, visited)?;
            }
            Node::Binary(_, a, b) => {
                self.variables(a, result, visited)?;
                self.variables(b, result, visited)?;
            }
            Node::Float(_, source) => self.variables(source, result, visited)?,
        }
        Some(())
    }

    fn point(&mut self, expr: &ScalarExpr, values: &BTreeMap<Variable, u32>) -> Option<u32> {
        if let Some(value) = self.points.get(&identity(expr)) {
            return Some(*value);
        }
        let value = match &*expr.node {
            Node::Constant(v) => Some(*v),
            Node::Range(_) => values.get(&Variable::Range(identity(expr))).copied(),
            Node::Cbuf { bank, byte } => self.read(*bank, *byte),
            Node::Builtin(builtin) => values.get(&Variable::Builtin(*builtin)).copied(),
            Node::FirstActive { .. } => values.get(&Variable::FirstActive(expr.clone())).copied(),
            Node::Select { yes, no, .. } => {
                let choice = *values.get(&Variable::Select(expr.clone()))?;
                self.point(if choice == 0 { no } else { yes }, values)
            }
            Node::Compare { cmp, signed, a, b } => Some(comparison(
                *cmp,
                *signed,
                self.point(a, values)?,
                self.point(b, values)?,
            )),
            Node::Conditional { condition, yes, no } => {
                let cond = self.point(condition, values)?;
                self.point(if cond != 0 { yes } else { no }, values)
            }
            Node::Binary(op, a, b) => {
                Some(exact(*op, self.point(a, values)?, self.point(b, values)?))
            }
            Node::Float(op, source) => unary(*op, self.point(source, values)?),
        }?;
        self.points.insert(identity(expr), value);
        Some(value)
    }

    fn domain(&mut self, expr: &ScalarExpr) -> Option<(u32, u32)> {
        if let Some(range) = self.ranges.get(&identity(expr)) {
            return *range;
        }
        let range = self.enumerate(expr);
        self.ranges.insert(identity(expr), range);
        range
    }

    fn enumerate(&mut self, expr: &ScalarExpr) -> Option<(u32, u32)> {
        let mut variables = BTreeMap::new();
        self.variables(expr, &mut variables, &mut BTreeSet::new())?;
        let combinations = variables.values().try_fold(1u64, |count, &(low, high)| {
            count
                .checked_mul(u64::from(high) - u64::from(low) + 1)
                .filter(|&n| n <= 4096)
        });
        let Some(combinations) = combinations else {
            // Widen only after resolving bounded child domains: a large lane
            // product must not destroy a correlated group-derived mask chain.
            return self.interval(expr);
        };
        let mut result = (u32::MAX, 0);
        for mut ordinal in 0..combinations {
            let mut values = BTreeMap::new();
            for (variable, &(low, high)) in &variables {
                let count = u64::from(high) - u64::from(low) + 1;
                values.insert(variable.clone(), low + (ordinal % count) as u32);
                ordinal /= count;
            }
            self.points.clear();
            let value = self.point(expr, &values)?;
            result.0 = result.0.min(value);
            result.1 = result.1.max(value);
        }
        Some(result)
    }
}

pub(super) fn eval(
    expr: &ScalarExpr,
    read: &mut impl FnMut(u8, u32) -> Option<u32>,
    groups: [u32; 3],
    local: [u32; 3],
) -> Option<(u32, u32)> {
    Environment {
        read,
        cbuf: BTreeMap::new(),
        groups,
        local,
        points: HashMap::new(),
        ranges: HashMap::new(),
    }
    .domain(expr)
}
