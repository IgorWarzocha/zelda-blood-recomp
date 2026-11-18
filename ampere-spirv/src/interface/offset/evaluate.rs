//! Source-owned scalar structure with operation-local numeric inputs and facts.
use super::*;
mod domain;
mod enclosure;
mod extrema;
mod finite;
mod plan;
mod point;
mod program;
mod streaming;
use plan::{Operation, Plan, Variable};
pub use program::{ScalarProgram, ScalarProgramWork};
pub use streaming::ScalarDomainWork;

type Bounds = (u32, u32);
// Captured reached-consumer domains combine tile geometry with loop counters.
// Larger no-word domains may use the separately budgeted streaming fallback.
const MAX_POINTS: usize = 65_536;

/// Numeric facts belong to one operation's immutable queued inputs and geometry.
/// Immutable programs may outlive commands; subdomains and work budgets may not.
pub struct ScalarEvaluator {
    plan: program::Owner,
    groups: [u32; 3],
    local: [u32; 3],
    words: Vec<Option<Option<u32>>>,
    ranges: Vec<Option<Option<Bounds>>>,
    total_ranges: Vec<Option<Option<Bounds>>>,
    enclosed_ranges: Vec<Option<Option<Bounds>>>,
    enclosed_variables: Vec<Option<Option<Bounds>>>,
    finite: finite::Values,
    variable_ranges: Vec<Option<Option<Bounds>>>,
    variable_values: Vec<u32>,
    point_values: Vec<u32>,
    point_epochs: Vec<u64>,
    point_tables: Vec<Option<point::Cache>>,
    streaming: streaming::Streaming,
    epoch: u64,
    valid: bool,
}

impl ScalarEvaluator {
    pub fn new(groups: [u32; 3], local: [u32; 3]) -> Self {
        Self {
            plan: program::Owner::default(),
            groups,
            local,
            words: Vec::new(),
            ranges: Vec::new(),
            total_ranges: Vec::new(),
            enclosed_ranges: Vec::new(),
            enclosed_variables: Vec::new(),
            finite: finite::Values::default(),
            variable_ranges: Vec::new(),
            variable_values: Vec::new(),
            point_values: Vec::new(),
            point_epochs: Vec::new(),
            point_tables: Vec::new(),
            streaming: streaming::Streaming::default(),
            epoch: 0,
            valid: true,
        }
    }

    pub fn evaluate(
        &mut self,
        expression: &ScalarExpr,
        read: &mut impl FnMut(u8, u32) -> Option<u32>,
    ) -> Option<Bounds> {
        let root = self.prepare(expression, read)?;
        self.prepare_domain();
        self.domain(root)
    }

    /// A total enclosing interval, without enumerating invocation coordinates.
    /// Its endpoints need not be reachable. Use it only where containment is
    /// sufficient, never to infer a selected address or handle from a sample.
    pub fn enclosing(
        &mut self,
        expression: &ScalarExpr,
        read: &mut impl FnMut(u8, u32) -> Option<u32>,
    ) -> Option<Bounds> {
        let root = self.prepare(expression, read)?;
        self.prepare_enclosure();
        self.enclosure(root, false)
    }

    /// Sorted, unique, complete candidate values, possibly including infeasible
    /// combinations of independent operands. Never truncate a result. At most
    /// 64 values per node and a shared per-attempt work budget are permitted.
    /// Failed sparse nodes may admit a small total enclosing interval, using
    /// the same budget without enumerating their invocation domains.
    pub fn finite_values(
        &mut self,
        expression: &ScalarExpr,
        limit: usize,
        read: &mut impl FnMut(u8, u32) -> Option<u32>,
    ) -> Option<Vec<u32>> {
        if limit == 0 {
            return None;
        }
        let root = self.prepare(expression, read)?;
        self.finite.entries.resize(self.plan.nodes.len(), None);
        let values = self.finite_node(root)?;
        (values.len() <= limit).then(|| values.to_vec())
    }

    fn prepare(
        &mut self,
        expression: &ScalarExpr,
        read: &mut impl FnMut(u8, u32) -> Option<u32>,
    ) -> Option<usize> {
        let root = self.plan.compile(expression);
        self.words.resize(self.plan.words.len(), None);
        let mut complete = true;
        // Replay every dependency through the callback, including cache hits.
        // Runtime caches recording observed inputs must not miss a CB word
        // merely because another term already resolved its shared subdomain.
        for &slot in self.plan.words(root).iter() {
            let (bank, byte) = self.plan.words[slot];
            let current = read(bank, byte);
            if let Some(previous) = self.words[slot] {
                self.valid &= previous == current;
            } else {
                self.words[slot] = Some(current);
            }
            complete &= current.is_some();
        }
        if !self.valid || !complete {
            return None;
        }
        Some(root)
    }

    fn prepare_enclosure(&mut self) {
        self.enclosed_ranges.resize(self.plan.nodes.len(), None);
        self.enclosed_variables
            .resize(self.plan.variables.len(), None);
    }

    fn prepare_domain(&mut self) {
        self.ranges.resize(self.plan.nodes.len(), None);
        self.total_ranges.resize(self.plan.nodes.len(), None);
        self.variable_ranges.resize(self.plan.variables.len(), None);
        self.variable_values.resize(self.plan.variables.len(), 0);
        self.point_values.resize(self.plan.nodes.len(), 0);
        self.point_epochs.resize(self.plan.nodes.len(), 0);
        self.point_tables
            .resize_with(self.plan.nodes.len(), || None);
    }

    /// Drain diagnostic work only. Per-evaluator limits remain consumed.
    pub fn take_domain_work(&mut self) -> ScalarDomainWork {
        self.streaming.take_work()
    }

    pub fn take_program_work(&mut self) -> ScalarProgramWork {
        self.plan.take_work()
    }

    fn builtin(&self, builtin: ScalarBuiltin) -> Option<Bounds> {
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

    fn variable_bounds(&mut self, id: usize) -> Option<Bounds> {
        if let Some(value) = self.variable_ranges[id] {
            return value;
        }
        let value = match self.plan.variables[id] {
            Variable::Builtin(builtin) => self.builtin(builtin),
            Variable::FirstActive(source) => self.domain(source),
            Variable::Range {
                source: Some(source),
                ..
            } => self.domain(source),
            Variable::Range { min, max, .. } => Some((min, max)),
            Variable::Select => Some((0, 1)),
        };
        self.variable_ranges[id] = Some(value);
        value
    }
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

pub(super) fn eval(
    expression: &ScalarExpr,
    read: &mut impl FnMut(u8, u32) -> Option<u32>,
    groups: [u32; 3],
    local: [u32; 3],
) -> Option<Bounds> {
    ScalarEvaluator::new(groups, local).evaluate(expression, read)
}
