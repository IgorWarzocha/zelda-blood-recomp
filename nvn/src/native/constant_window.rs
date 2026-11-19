//! Compiler-proven constant prefixes, separate from the original declaration.
use super::replay::Range;
use shader::native::ConstantUse;

pub(super) struct Capture {
    pub range: Range,
    pub bytes: u64,
}

pub(super) fn bytes(constant: &ConstantUse, declared: u64) -> u64 {
    // Without indexed addressing, analysis visits every constant operand and
    // minimum_bytes is the greatest static end. Dynamic and flat accesses
    // retain the complete declaration, including unclassified zero bounds.
    if constant.indexed || constant.minimum_bytes == 0 {
        declared
    } else {
        declared.min(u64::from(constant.minimum_bytes))
    }
}
