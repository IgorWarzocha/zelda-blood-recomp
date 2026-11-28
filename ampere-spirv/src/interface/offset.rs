//! Bounded U32 displacement expressions over authoritative queued scalar inputs.
use std::{collections::HashSet, mem::size_of, sync::Arc};
mod domain;
mod evaluate;
pub use evaluate::{ScalarDomainWork, ScalarEvaluator, ScalarProgram, ScalarProgramWork};
mod range;
mod rebind;
pub(crate) use rebind::Rebinding;
mod storage;
use storage::Storage;

// Shared expression DAGs retain complete address chains; evaluation memoizes
// nodes and bounds its Cartesian domains independently of this source budget.
const MAX_DEPTH: u8 = 64;
const MAX_NODES: u16 = 4096;
const RANGE: u8 = 1;
const INDEPENDENT: u8 = 2;
const VARYING: u8 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ScalarOp {
    Add,
    Sub,
    Mul,
    MulHi,
    Div,
    Rem,
    And,
    Or,
    Xor,
    Shl,
    Shr,
    Sar,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ScalarBuiltin {
    Lane,
    Local(u8),
    Group(u8),
    Global(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ScalarCmp {
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Node {
    Constant(u32),
    Range(range::RangeValue),
    Cbuf {
        bank: u8,
        byte: u32,
    },
    Builtin(ScalarBuiltin),
    Binary(ScalarOp, ScalarExpr, ScalarExpr),
    Float(FloatOp, ScalarExpr),
    FirstActive {
        site: u32,
        source: ScalarExpr,
    },
    Select {
        site: u32,
        yes: ScalarExpr,
        no: ScalarExpr,
    },
    Compare {
        cmp: ScalarCmp,
        signed: bool,
        a: ScalarExpr,
        b: ScalarExpr,
    },
    Conditional {
        condition: ScalarExpr,
        yes: ScalarExpr,
        no: ScalarExpr,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum FloatOp {
    SignedAbs,
    IntToFloatRz { signed: bool },
    Multiply { factor: u32 },
    FloatToIntRz { signed: bool, flush: bool },
}

/// Add/subtract/multiply wrap at 32 bits. Shifts clamp at 32 (logical zero,
/// arithmetic sign-fill); a wrapping guest shift explicitly masks its amount.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ScalarExpr {
    node: Storage,
    depth: u8,
    nodes: u16,
    // Exact properties of this immutable expression, never of queued values.
    flags: u8,
}

impl ScalarExpr {
    pub fn constant(value: u32) -> Self {
        Self::leaf(Node::Constant(value))
    }
    pub fn cbuf(bank: u8, byte: u32) -> Option<Self> {
        (bank < super::CBUF_COUNT as u8 && byte.is_multiple_of(4))
            .then(|| Self::leaf(Node::Cbuf { bank, byte }))
    }
    pub fn builtin(value: ScalarBuiltin) -> Self {
        Self::leaf(Node::Builtin(value))
    }
    pub fn as_constant(&self) -> Option<u32> {
        if let Node::Constant(value) = *self.node() {
            Some(value)
        } else {
            None
        }
    }
    pub fn invocation_invariant(&self) -> bool {
        self.flags & VARYING == 0
    }
    fn correlated(&self) -> bool {
        self.flags & INDEPENDENT == 0
    }
    fn unary(op: FloatOp, source: Self) -> Option<Self> {
        if let Some(value) = source.as_constant() {
            return Some(Self::constant(evaluate::unary(op, value)?));
        }
        let depth = source.depth + 1;
        let nodes = source.nodes + 1;
        if depth > MAX_DEPTH || nodes > MAX_NODES {
            return None;
        }
        Some(Self {
            flags: source.flags,
            node: Storage::Shared(Arc::new(Node::Float(op, source))),
            depth,
            nodes,
        })
    }
    pub fn signed_abs(source: Self) -> Option<Self> {
        Self::unary(FloatOp::SignedAbs, source)
    }
    pub fn int_to_float_rz(source: Self, signed: bool) -> Option<Self> {
        Self::unary(FloatOp::IntToFloatRz { signed }, source)
    }
    pub fn multiply_positive_float(source: Self, factor: u32) -> Option<Self> {
        let value = f32::from_bits(factor);
        if !value.is_normal() || value <= 0.0 {
            return None;
        }
        Self::unary(FloatOp::Multiply { factor }, source)
    }
    pub fn float_to_int_rz(source: Self, signed: bool, flush: bool) -> Option<Self> {
        Self::unary(FloatOp::FloatToIntRz { signed, flush }, source)
    }
    pub fn first_active(site: u32, source: Self) -> Option<Self> {
        if source.invocation_invariant() {
            return Some(source);
        }
        let depth = source.depth + 1;
        let nodes = source.nodes + 1;
        if depth > MAX_DEPTH || nodes > MAX_NODES {
            return None;
        }
        Some(Self {
            flags: source.flags | INDEPENDENT | VARYING,
            node: Storage::Shared(Arc::new(Node::FirstActive { site, source })),
            depth,
            nodes,
        })
    }
    pub fn select(site: u32, yes: Self, no: Self) -> Option<Self> {
        if yes.same_value(&no) {
            return Some(yes);
        }
        let depth = yes.depth.max(no.depth) + 1;
        let nodes = yes.nodes.checked_add(no.nodes)?.checked_add(1)?;
        if depth > MAX_DEPTH || nodes > MAX_NODES {
            return None;
        }
        Some(Self {
            flags: yes.flags | no.flags | INDEPENDENT | VARYING,
            node: Storage::Shared(Arc::new(Node::Select { site, yes, no })),
            depth,
            nodes,
        })
    }
    pub fn compare(cmp: ScalarCmp, signed: bool, a: Self, b: Self) -> Option<Self> {
        // Retain even a first-iteration constant comparison: its branch edge
        // bounds the corresponding loop phi before interval widening occurs.
        let depth = a.depth.max(b.depth) + 1;
        let nodes = a.nodes.checked_add(b.nodes)?.checked_add(1)?;
        if depth > MAX_DEPTH || nodes > MAX_NODES {
            return None;
        }
        Some(Self {
            flags: a.flags | b.flags,
            node: Storage::Shared(Arc::new(Node::Compare { cmp, signed, a, b })),
            depth,
            nodes,
        })
    }
    pub fn conditional(condition: Self, yes: Self, no: Self) -> Option<Self> {
        if let Some(condition) = condition.as_constant() {
            return Some(if condition != 0 { yes } else { no });
        }
        if yes.same_value(&no) {
            return Some(yes);
        }
        let depth = condition.depth.max(yes.depth).max(no.depth) + 1;
        let nodes = condition
            .nodes
            .checked_add(yes.nodes)?
            .checked_add(no.nodes)?
            .checked_add(1)?;
        if depth > MAX_DEPTH || nodes > MAX_NODES {
            return None;
        }
        Some(Self {
            flags: condition.flags | yes.flags | no.flags,
            node: Storage::Shared(Arc::new(Node::Conditional { condition, yes, no })),
            depth,
            nodes,
        })
    }
    pub fn binary(op: ScalarOp, a: Self, b: Self) -> Option<Self> {
        use ScalarOp::*;
        let (left, right) = (a.as_constant(), b.as_constant());
        if matches!(op, Div | Rem) && right.is_none_or(|divisor| divisor == 0) {
            return None;
        }
        if let (Some(a), Some(b)) = (left, right) {
            return Some(Self::constant(exact(op, a, b)));
        }
        if op == Shr
            && let Some(shift) = right
        {
            if let Some(divided) = a.magic_division(shift) {
                return Some(divided);
            }
        }
        if op == Add {
            if let Some(remainder) = a.remainder(&b).or_else(|| b.remainder(&a)) {
                return Some(remainder);
            }
        }
        if right == Some(0) && matches!(op, Add | Sub | Or | Xor | Shl | Shr | Sar)
            || right == Some(1) && op == Mul
            || right == Some(u32::MAX) && op == And
        {
            return Some(a);
        }
        if left == Some(0) && matches!(op, Add | Or | Xor)
            || left == Some(1) && op == Mul
            || left == Some(u32::MAX) && op == And
        {
            return Some(b);
        }
        if (left == Some(0) || right == Some(0)) && matches!(op, Mul | And) {
            return Some(Self::constant(0));
        }
        if a.same_value(&b) && matches!(op, Sub | Xor) {
            return Some(Self::constant(0));
        }
        if a.same_value(&b) && matches!(op, And | Or) {
            return Some(a);
        }
        let depth = a.depth.max(b.depth) + 1;
        let nodes = a.nodes.checked_add(b.nodes)?.checked_add(1)?;
        if depth > MAX_DEPTH || nodes > MAX_NODES {
            return None;
        }
        Some(Self {
            flags: a.flags | b.flags,
            node: Storage::Shared(Arc::new(Node::Binary(op, a, b))),
            depth,
            nodes,
        })
    }

    fn magic_division(&self, shift: u32) -> Option<Self> {
        if shift >= 32 {
            return None;
        }
        let node = self.node();
        let Node::Binary(ScalarOp::MulHi, a, b) = &*node else {
            return None;
        };
        let (numerator, multiplier) = if let Some(m) = b.as_constant() {
            (a, m)
        } else {
            (b, a.as_constant()?)
        };
        if multiplier == 0 {
            return None;
        }
        let scale = 1u128 << (32 + shift);
        let divisor = scale.div_ceil(u128::from(multiplier));
        let divisor = u32::try_from(divisor).ok()?;
        if divisor == 0 || scale.div_ceil(u128::from(divisor)) != u128::from(multiplier) {
            return None;
        }
        let error = u128::from(multiplier) * u128::from(divisor) - scale;
        // For n=q*d+r, the extra fractional term E*n/(d*scale) cannot
        // carry r/d across one. This proves the quotient for every U32 n.
        if error * u128::from(u32::MAX) >= scale {
            return None;
        }
        Self::binary(ScalarOp::Div, numerator.clone(), Self::constant(divisor))
    }

    fn remainder(&self, product: &Self) -> Option<Self> {
        let product_node = product.node();
        let Node::Binary(ScalarOp::Mul, a, b) = &*product_node else {
            return None;
        };
        let (quotient, multiplier) = if let Some(k) = b.as_constant() {
            (a, k)
        } else {
            (b, a.as_constant()?)
        };
        let quotient_node = quotient.node();
        let Node::Binary(ScalarOp::Div, numerator, divisor) = &*quotient_node else {
            return None;
        };
        if !numerator.same_value(self) || multiplier != divisor.as_constant()?.wrapping_neg() {
            return None;
        }
        Self::binary(ScalarOp::Rem, self.clone(), divisor.clone())
    }

    /// Inclusive bounds from at most 4096 independent domain combinations;
    /// larger domains retain conservative interval bounds. CB words are read
    /// once per evaluation. Unknown inputs/geometry never establish coverage.
    pub fn eval(
        &self,
        read: &mut impl FnMut(u8, u32) -> Option<u32>,
        groups: [u32; 3],
        local: [u32; 3],
    ) -> Option<(u32, u32)> {
        evaluate::eval(self, read, groups, local)
    }
}

fn comparison(cmp: ScalarCmp, signed: bool, a: u32, b: u32) -> u32 {
    let order = if signed {
        (a as i32).cmp(&(b as i32))
    } else {
        a.cmp(&b)
    };
    u32::from(match cmp {
        ScalarCmp::Equal => order.is_eq(),
        ScalarCmp::NotEqual => !order.is_eq(),
        ScalarCmp::Less => order.is_lt(),
        ScalarCmp::LessEqual => !order.is_gt(),
        ScalarCmp::Greater => order.is_gt(),
        ScalarCmp::GreaterEqual => !order.is_lt(),
    })
}

fn exact(op: ScalarOp, a: u32, b: u32) -> u32 {
    use ScalarOp::*;
    match op {
        Add => a.wrapping_add(b),
        Sub => a.wrapping_sub(b),
        Mul => a.wrapping_mul(b),
        MulHi => ((u64::from(a) * u64::from(b)) >> 32) as u32,
        Div => a / b,
        Rem => a % b,
        And => a & b,
        Or => a | b,
        Xor => a ^ b,
        Shl => a.checked_shl(b).unwrap_or(0),
        Shr => a.checked_shr(b).unwrap_or(0),
        Sar => ((a as i32) >> b.min(31)) as u32,
    }
}

fn possible_bits((low, high): (u32, u32)) -> u32 {
    let varying = low ^ high;
    let mask = if varying == 0 {
        0
    } else {
        u32::MAX >> varying.leading_zeros()
    };
    high | mask
}

fn bounds(op: ScalarOp, a: (u32, u32), b: (u32, u32)) -> (u32, u32) {
    use ScalarOp::*;
    let full = (0, u32::MAX);
    if a.0 == a.1 && b.0 == b.1 {
        let value = exact(op, a.0, b.0);
        return (value, value);
    }
    match op {
        Add => {
            a.1.checked_add(b.1)
                .map(|max| (a.0 + b.0, max))
                .unwrap_or(full)
        }
        Sub => {
            a.0.checked_sub(b.1)
                .map(|min| (min, a.1 - b.0))
                .unwrap_or(full)
        }
        Mul => {
            a.1.checked_mul(b.1)
                .map(|max| (a.0 * b.0, max))
                .unwrap_or(full)
        }
        MulHi => (
            ((u64::from(a.0) * u64::from(b.0)) >> 32) as u32,
            ((u64::from(a.1) * u64::from(b.1)) >> 32) as u32,
        ),
        Div => (a.0 / b.0, a.1 / b.0),
        Rem if a.0 / b.0 == a.1 / b.0 => (a.0 % b.0, a.1 % b.0),
        Rem => (0, (b.0 - 1).min(a.1)),
        And => (0, possible_bits(a) & possible_bits(b)),
        Or | Xor => (0, possible_bits(a) | possible_bits(b)),
        Shl if b.1 < 32 && u64::from(a.1) << b.1 <= u64::from(u32::MAX) => (a.0 << b.0, a.1 << b.1),
        Shl if b.0 >= 32 => (0, 0),
        Shr => (exact(Shr, a.0, b.1), exact(Shr, a.1, b.0)),
        Sar if a.1 <= i32::MAX as u32 => (exact(Sar, a.0, b.1), exact(Sar, a.1, b.0)),
        Sar if a.0 > i32::MAX as u32 => (exact(Sar, a.0, b.0), exact(Sar, a.1, b.1)),
        _ => full,
    }
}

// Exact singleton evaluation without inventing an invocation domain.
impl ScalarExpr {
    /// Visits the immutable CB coordinates of a device-wide uniform value.
    /// Even a workgroup-uniform builtin is not a single value per launch.
    pub fn queued_words(&self, visit: &mut impl FnMut(u8, u32)) -> bool {
        match &*self.node() {
            Node::Constant(_) => true,
            Node::Cbuf { bank, byte } => {
                visit(*bank, *byte);
                true
            }
            Node::Binary(_, a, b) | Node::Compare { a, b, .. } => {
                a.queued_words(visit) && b.queued_words(visit)
            }
            Node::Float(_, value) => value.queued_words(visit),
            Node::Conditional { condition, yes, no } => {
                condition.queued_words(visit) && yes.queued_words(visit) && no.queued_words(visit)
            }
            Node::Builtin(_) | Node::Range(_) | Node::FirstActive { .. } | Node::Select { .. } => {
                false
            }
        }
    }

    /// Read live words from the original command's authority; no launch shape
    /// is substituted for a builtin or other varying source.
    pub fn eval_queued_uniform(
        &self,
        read: &mut impl FnMut(u8, u32) -> Option<u32>,
    ) -> Option<u32> {
        match &*self.node() {
            Node::Constant(value) => Some(*value),
            Node::Cbuf { bank, byte } => read(*bank, *byte),
            Node::Binary(op, a, b) => Some(exact(
                *op,
                a.eval_queued_uniform(read)?,
                b.eval_queued_uniform(read)?,
            )),
            Node::Float(op, value) => evaluate::unary(*op, value.eval_queued_uniform(read)?),
            Node::Compare { cmp, signed, a, b } => Some(comparison(
                *cmp,
                *signed,
                a.eval_queued_uniform(read)?,
                b.eval_queued_uniform(read)?,
            )),
            Node::Conditional { condition, yes, no } => {
                let selected = if condition.eval_queued_uniform(read)? != 0 {
                    yes
                } else {
                    no
                };
                selected.eval_queued_uniform(read)
            }
            Node::Builtin(_) | Node::Range(_) | Node::FirstActive { .. } | Node::Select { .. } => {
                None
            }
        }
    }
}

// Account immutable DAG ownership without counting shared subexpressions twice.
impl ScalarExpr {
    pub(crate) fn retained_bytes(&self, visited: &mut HashSet<usize>) -> usize {
        if !visited.insert(self.runtime_identity()) {
            return 0;
        }
        let mut pending = vec![self];
        let mut bytes = 0usize;
        // Requested allocation sizes plus Arc counters, not process RSS or
        // allocator bookkeeping. Inline domains occupy their owner's storage.
        while let Some(expression) = pending.pop() {
            let Storage::Shared(node) = &expression.node else {
                continue;
            };
            bytes = bytes.saturating_add(size_of::<Node>() + 2 * size_of::<usize>());
            let children = match &**node {
                Node::Range(range) => [range.source.as_ref(), None, None],
                Node::Binary(_, a, b) | Node::Compare { a, b, .. } => [Some(a), Some(b), None],
                Node::Float(_, source) | Node::FirstActive { source, .. } => {
                    [Some(source), None, None]
                }
                Node::Select { yes, no, .. } => [Some(yes), Some(no), None],
                Node::Conditional { condition, yes, no } => [Some(condition), Some(yes), Some(no)],
                Node::Constant(_) | Node::Cbuf { .. } | Node::Builtin(_) => [None; 3],
            };
            for child in children.into_iter().flatten() {
                if visited.insert(child.runtime_identity()) {
                    pending.push(child);
                }
            }
        }
        bytes
    }
}
