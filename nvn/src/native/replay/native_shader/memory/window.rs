//! Checked consumer windows and their existing bound-allocation alternatives.
use super::*;

pub(super) fn possible(pointer: u64, width: u32, offsets: n::OffsetRange) -> Option<Range> {
    let start = pointer.checked_add_signed(offsets.min)?;
    let end = pointer
        .checked_add_signed(offsets.max)?
        .checked_add(u64::from(width))?;
    (width != 0 && offsets.min <= offsets.max && start < end).then_some(Range {
        address: start,
        size: end - start,
    })
}

pub(super) fn covered(
    pointer: u64,
    width: u32,
    allocation: Range,
    offsets: n::OffsetRange,
) -> Option<Range> {
    let possible = possible(pointer, width, offsets)?;
    let limit = allocation.address.checked_add(allocation.size)?;
    (possible.address >= allocation.address && possible.address + possible.size <= limit)
        .then_some(possible)
}

/// An extent can exceed its declared object without reaching every bound
/// alternative. Keep original whole objects and their unavailable witnesses;
/// only exclude permissions whose checked address windows cannot overlap them.
pub(super) fn fallback_access(range: Range, unknown: u32, windows: &[(Range, u32)]) -> u32 {
    windows
        .iter()
        .fold(unknown, |access, (window, permission)| {
            let overlaps = range.address.checked_add(range.size).is_none_or(|end| {
                range.address < window.address + window.size && window.address < end
            });
            access | if overlaps { *permission } else { 0 }
        })
}
