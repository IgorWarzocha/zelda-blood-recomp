//! A pre-bound gate and its physical recordings keep the same native ops.
use super::{Error, Op};
use std::{ops::Deref, sync::Arc};

pub(super) enum LaunchOps {
    Ordered(Vec<Op>),
    Gate(Arc<[Op]>),
}

impl Default for LaunchOps {
    fn default() -> Self {
        Self::Ordered(Vec::new())
    }
}

impl LaunchOps {
    pub(super) fn gate(ops: Vec<Op>) -> Self {
        if ops.is_empty() {
            Self::default()
        } else {
            Self::Gate(ops.into())
        }
    }

    pub(super) fn lend_gate(&self) -> Result<Self, Error> {
        match self {
            Self::Gate(ops) => Ok(Self::Gate(ops.clone())),
            Self::Ordered(ops) if ops.is_empty() => Ok(Self::default()),
            _ => Err(Error::Invalid("conditional launch owner")),
        }
    }

    pub(super) fn owned_bytes(&self) -> usize {
        match self {
            Self::Ordered(ops) => ops.capacity() * std::mem::size_of::<Op>(),
            Self::Gate(_) => 0,
        }
    }
}

impl Deref for LaunchOps {
    type Target = [Op];

    fn deref(&self) -> &[Op] {
        match self {
            Self::Ordered(ops) => ops,
            Self::Gate(ops) => ops,
        }
    }
}
