//! Alias containment for admitted physical source windows.
use super::*;
pub(super) fn subwindow(original: Span, current: Span) -> Option<u64> {
    let delta = current.offset.checked_sub(original.offset)?;
    (delta <= original.size
        && current.size <= original.size - delta
        && original.serial == current.serial
        && original.pool == current.pool
        && original.storage_size == current.storage_size
        && match (original.cpu_address, current.cpu_address) {
            (Some(a), Some(b)) => a.checked_add(delta) == Some(b),
            (None, None) => true,
            _ => false,
        })
    .then_some(delta)
}
