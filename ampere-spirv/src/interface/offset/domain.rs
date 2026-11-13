//! Alpha-equivalent independent envelopes converge without equating values.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct Domains {
    forward: BTreeMap<usize, usize>,
    reverse: BTreeMap<usize, usize>,
    visited: BTreeSet<(usize, usize)>,
}

impl Domains {
    fn equal(&mut self, a: &ScalarExpr, b: &ScalarExpr) -> bool {
        let ids = (Arc::as_ptr(&a.node) as usize, Arc::as_ptr(&b.node) as usize);
        if !self.visited.insert(ids) {
            return true;
        }
        match (&*a.node, &*b.node) {
            (Node::Constant(a), Node::Constant(b)) => a == b,
            (Node::Builtin(a), Node::Builtin(b)) => a == b,
            (Node::Cbuf { bank: a, byte: x }, Node::Cbuf { bank: b, byte: y }) => a == b && x == y,
            (Node::Range(a), Node::Range(b)) => {
                if a.min != b.min
                    || a.max != b.max
                    || self.forward.get(&ids.0).is_some_and(|&id| id != ids.1)
                    || self.reverse.get(&ids.1).is_some_and(|&id| id != ids.0)
                {
                    return false;
                }
                self.forward.insert(ids.0, ids.1);
                self.reverse.insert(ids.1, ids.0);
                match (&a.source, &b.source) {
                    (None, None) => true,
                    (Some(a), Some(b)) => self.equal(a, b),
                    _ => false,
                }
            }
            (Node::Binary(op, a, b), Node::Binary(other, x, y)) => {
                op == other && self.equal(a, x) && self.equal(b, y)
            }
            (Node::Float(op, a), Node::Float(other, b)) => op == other && self.equal(a, b),
            (
                Node::FirstActive { site: a, source: x },
                Node::FirstActive { site: b, source: y },
            ) => a == b && self.equal(x, y),
            (
                Node::Select {
                    site: a,
                    yes: x,
                    no: y,
                },
                Node::Select {
                    site: b,
                    yes: z,
                    no: w,
                },
            ) => a == b && self.equal(x, z) && self.equal(y, w),
            (
                Node::Compare {
                    cmp: a,
                    signed: b,
                    a: x,
                    b: y,
                },
                Node::Compare {
                    cmp: c,
                    signed: d,
                    a: z,
                    b: w,
                },
            ) => a == c && b == d && self.equal(x, z) && self.equal(y, w),
            (
                Node::Conditional {
                    condition: a,
                    yes: b,
                    no: c,
                },
                Node::Conditional {
                    condition: x,
                    yes: y,
                    no: z,
                },
            ) => self.equal(a, x) && self.equal(b, y) && self.equal(c, z),
            _ => false,
        }
    }
}

impl ScalarExpr {
    /// Equality of admissible envelopes, never permission for x-x or other
    /// value-identity algebra. The bijection preserves repeated-input aliases.
    pub fn same_envelope_domain(&self, other: &Self) -> bool {
        matches!((&*self.node, &*other.node),
            (Node::Range(a), Node::Range(b)) if a.source.is_some() && b.source.is_some())
            && Domains::default().equal(self, other)
    }
}
