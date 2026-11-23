//! Device-qualified producer class of an original table operand.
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
