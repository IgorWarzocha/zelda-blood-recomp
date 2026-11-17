//! Register-handle producers are source facts, never queued-value authority.
use crate::interface::{GlobalRoot, ScalarExpr};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ImageHandleValue {
    Scalar(ScalarExpr),
    /// One u32 loaded through a complete CB64 origin and scalar displacement.
    /// The runtime must resolve a singleton address and its actual queued owner.
    Loaded(GlobalRoot),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImageHandleSource {
    /// Original image instruction; register names alone do not identify values.
    pub instruction: u32,
    pub value: ImageHandleValue,
}
