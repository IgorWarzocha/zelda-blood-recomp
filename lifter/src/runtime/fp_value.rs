//! Recipe and slot ABI constants for `cg_guest_fp_value_v2`.
pub(crate) const INT_CAST: u32 = 0x80;
pub(crate) const FP_ESTIMATE_BASE: u32 = 16;
pub(crate) const FP_VALUE_OPERANDS: usize = 3;
pub(crate) const FP_VALUE_OUTPUT: usize = 2 * FP_VALUE_OPERANDS;
pub(crate) const FP_VALUE_WORDS: usize = FP_VALUE_OUTPUT + 2;
