//! Device-qualified producer class of an original table operand.
use std::sync::Arc;
#[derive(Clone, Copy, Default)]
#[repr(u8)]
pub enum OrdinalClass {
    #[default]
    Empty = 0,
    CompleteSmall,
    CompleteWide,
    SelectedSmall,
    SelectedWide,
    Mixed,
    Private,
}

/// Exact CPU ordinal words, nominated by native admission. The current
/// snapshot still owns table/cell lifetimes and its material owns all targets.
#[derive(Default, Clone)]
pub struct OrdinalOperand {
    pub class: OrdinalClass,
    pub address: u64,
    pub values: Option<Arc<[(u32, u32)]>>,
}

pub(super) const TAPE_COMPLETE: usize = 256;
pub(super) const TAPE_SELECTED: usize = 64;
pub const TAPE_ORDINAL_END: u32 = 2048;

impl OrdinalClass {
    pub const COUNT: usize = 7;
    pub const LABELS: [&'static str; Self::COUNT] = [
        "empty",
        "complete_small",
        "complete_wide",
        "selected_small",
        "selected_wide",
        "mixed",
        "private",
    ];
    pub(super) const COMPLETE_ROWS: usize = 64;
    pub(super) const SELECTED_ROWS: usize = 32;
    pub(super) const SELECTED_END: u32 = 512;

    pub(super) fn complete(rows: u32) -> Self {
        if rows as usize <= Self::COMPLETE_ROWS {
            Self::CompleteSmall
        } else {
            Self::CompleteWide
        }
    }

    pub(super) fn selected(rows: usize, end: u32, owned: bool) -> Self {
        if !owned {
            Self::Mixed
        } else if rows <= Self::SELECTED_ROWS && end <= Self::SELECTED_END {
            Self::SelectedSmall
        } else {
            Self::SelectedWide
        }
    }
}
