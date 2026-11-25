//! Original admitted ordinal words and addresses, without a derived producer label.
use std::sync::Arc;
/// Exact CPU ordinal words, nominated by native admission. The current
/// snapshot still owns table/cell lifetimes and its material owns all targets.
#[derive(Default, Clone)]
pub struct OrdinalOperand {
    pub address: u64,
    pub values: Option<Arc<[(u32, u32)]>>,
}

pub(super) const TAPE_COMPLETE: usize = 256;
pub(super) const TAPE_SELECTED: usize = 64;
pub const TAPE_ORDINAL_END: u32 = 2048;
