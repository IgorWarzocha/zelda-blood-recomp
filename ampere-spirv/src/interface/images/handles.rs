//! Register-handle producers are source facts, never queued-value authority.
use crate::interface::{GlobalRoot, ScalarExpr};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ImageHandleValue {
    /// A complete value domain, which may vary between invocations. Runtime
    /// resolves a bounded candidate set from the current queued inputs.
    Scalar(ScalarExpr),
    /// One u32 loaded through a complete CB64 origin and scalar displacement.
    /// Runtime must resolve every candidate address and its actual queued owner,
    /// or keep the handle opaque. An interval endpoint is not a selected word.
    Loaded(GlobalRoot),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImageHandleSource {
    /// Original image instruction; register names alone do not identify values.
    pub instruction: u32,
    pub value: ImageHandleValue,
    /// Original loaded register word within the full load, zero for scalar values.
    pub word_offset: u32,
}
