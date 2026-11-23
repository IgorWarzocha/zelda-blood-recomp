//! Independent bounded values at CFG edges, not correlated SSA identities.
use super::*;
use std::cmp::Ordering;

#[derive(Clone, Debug)]
pub(super) struct RangeValue {
    pub min: u32,
    pub max: u32,
    pub source: Option<ScalarExpr>,
    pub(super) identity: usize,
}

impl PartialEq for RangeValue {
    fn eq(&self, other: &Self) -> bool {
        self.identity == other.identity
    }
}
impl Eq for RangeValue {}
impl PartialOrd for RangeValue {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for RangeValue {
    fn cmp(&self, other: &Self) -> Ordering {
        self.identity.cmp(&other.identity)
    }
}

impl ScalarExpr {
    pub fn bounded(min: u32, max: u32) -> Self {
        assert!(min <= max);
        if min == max {
            Self::constant(min)
        } else {
            Self {
                node: Storage::Range {
                    min,
                    max,
                    identity: storage::fresh_identity(),
                },
                depth: 1,
                nodes: 1,
                flags: RANGE | INDEPENDENT | VARYING,
            }
        }
    }

    pub fn envelope(source: Self) -> Option<Self> {
        let inherited = match &*source.node() {
            Node::Range(range) => range.source.clone(),
            _ => None,
        };
        let source = inherited.unwrap_or(source);
        let depth = source.depth + 1;
        let nodes = source.nodes.checked_add(1)?;
        if depth > MAX_DEPTH || nodes > MAX_NODES {
            return None;
        }
        Some(Self {
            node: Storage::Shared(Arc::new(Node::Range(RangeValue {
                min: 0,
                max: u32::MAX,
                source: Some(source),
                identity: storage::fresh_identity(),
            }))),
            depth,
            nodes,
            flags: RANGE | INDEPENDENT | VARYING,
        })
    }

    pub fn same_value(&self, other: &Self) -> bool {
        self.runtime_identity() == other.runtime_identity() || (self.correlated() && self == other)
    }

    pub fn bounded_value(&self) -> Option<(u32, u32)> {
        match &*self.node() {
            Node::Constant(v) => Some((*v, *v)),
            Node::Range(range) if range.source.is_none() => Some((range.min, range.max)),
            _ => None,
        }
    }

    pub fn contains_range(&self) -> bool {
        self.flags & RANGE != 0
    }

    /// Geometry-independent bounds for forgetting relations across a CFG edge.
    pub fn static_range(&self) -> Option<(u32, u32)> {
        match &*self.node() {
            Node::Constant(_) => self.bounded_value(),
            Node::Range(range) => {
                if let Some(source) = &range.source {
                    source.static_range()
                } else {
                    self.bounded_value()
                }
            }
            Node::Binary(op, a, b) => Some(bounds(*op, a.static_range()?, b.static_range()?)),
            Node::Compare { .. } => Some((0, 1)),
            Node::FirstActive { source, .. } => source.static_range(),
            Node::Select { yes, no, .. } | Node::Conditional { yes, no, .. } => {
                let (a, b) = (yes.static_range()?, no.static_range()?);
                Some((a.0.min(b.0), a.1.max(b.1)))
            }
            _ => None,
        }
    }

    /// Allowed unsigned domain on one branch edge. Only a direct current-value
    /// identity authorizes refinement; equal ranges are not equal values.
    pub(crate) fn unsigned_edge_constraint(&self, mut truth: bool) -> Option<(Self, u32, u32)> {
        let mut condition = self.clone();
        let (cmp, subject, limit) = loop {
            match &*condition.node() {
                Node::Binary(ScalarOp::Xor, a, b) if b.as_constant() == Some(1) => {
                    condition = a.clone();
                    truth = !truth;
                }
                Node::Compare {
                    cmp,
                    signed: false,
                    a,
                    b,
                } => {
                    break (*cmp, a.clone(), b.as_constant()?);
                }
                _ => return None,
            }
        };
        use ScalarCmp::*;
        let (min, max) = match (cmp, truth) {
            (Less, true) | (GreaterEqual, false) => Some((0, limit.checked_sub(1)?)),
            (LessEqual, true) | (Greater, false) => Some((0, limit)),
            (Greater, true) | (LessEqual, false) => Some((limit.checked_add(1)?, u32::MAX)),
            (GreaterEqual, true) | (Less, false) => Some((limit, u32::MAX)),
            (Equal, true) | (NotEqual, false) => Some((limit, limit)),
            _ => None,
        }?;
        Some((subject, min, max))
    }
}
