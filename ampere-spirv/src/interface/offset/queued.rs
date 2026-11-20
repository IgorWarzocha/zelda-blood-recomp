//! Exact singleton evaluation without inventing an invocation domain.
use super::*;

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
