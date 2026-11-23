//! The source-owned affine directory is shared with late native selection.
use super::*;
use std::sync::OnceLock;

pub(super) type Spans = Arc<OnceLock<Arc<[n::MemorySpan]>>>;
