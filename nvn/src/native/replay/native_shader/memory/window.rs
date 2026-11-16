//! Complete signed consumer windows inside their original declared allocation.
use super::*;

pub(super) fn covered(
    pointer: u64,
    width: u32,
    allocation: Range,
    offsets: n::OffsetRange,
) -> Option<Range> {
    let start = pointer.checked_add_signed(offsets.min)?;
    let end = pointer
        .checked_add_signed(offsets.max)?
        .checked_add(u64::from(width))?;
    let limit = allocation.address.checked_add(allocation.size)?;
    (offsets.min <= offsets.max && start < end && start >= allocation.address && end <= limit).then(
        || Range {
            address: start,
            size: end - start,
        },
    )
}
