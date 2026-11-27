//! Register-handle producers are source facts, never queued-value authority.
use crate::interface::{GlobalRoot, ScalarExpr};
use std::sync::Arc;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ImageHandleValue {
    /// A complete value domain, which may vary between invocations. Runtime
    /// resolves a bounded candidate set from the current queued inputs.
    Scalar(ScalarExpr),
    /// Complete may-producers across source control flow. Runtime must resolve
    /// every candidate through its actual queued owner or keep the handle opaque.
    Loaded(Arc<[ImageHandleLoad]>),
}

impl ImageHandleValue {
    pub fn loads(&self) -> &[ImageHandleLoad] {
        match self {
            Self::Loaded(cases) => cases,
            Self::Scalar(_) => &[],
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImageHandleLoad {
    pub root: GlobalRoot,
    /// Original loaded register word within the full load.
    pub word_offset: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImageHandleSource {
    /// Original image instruction; register names alone do not identify values.
    pub instruction: u32,
    pub value: ImageHandleValue,
}
