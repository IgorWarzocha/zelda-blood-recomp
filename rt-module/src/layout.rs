//! Layout rows are a non-empty subsequence of Horizon load order.

use crate::error::LoadError;
use crate::record::{LayoutEntry, ADDRESS_LIMIT, BASE_ALIGN};

pub(crate) fn validate(layout: &[LayoutEntry]) -> Result<(), LoadError> {
    if layout.is_empty() {
        return Err(LoadError::EmptyLayout);
    }
    let mut previous: Option<u8> = None;
    let mut ranges = Vec::with_capacity(layout.len());
    for (index, entry) in layout.iter().enumerate() {
        if layout[..index]
            .iter()
            .any(|earlier| earlier.name == entry.name)
        {
            return Err(LoadError::Duplicate { name: entry.name });
        }
        let ordinal = entry.name.ordinal();
        if previous.is_some_and(|prev| ordinal < prev) {
            return Err(LoadError::OutOfOrder { name: entry.name });
        }
        previous = Some(ordinal);
        if entry.base.get() % BASE_ALIGN != 0 {
            return Err(LoadError::UnalignedBase { name: entry.name });
        }
        if entry.size == 0 {
            return Err(LoadError::ZeroSize { name: entry.name });
        }
        let Some(end) = entry.base.get().checked_add(entry.size) else {
            return Err(LoadError::AddressLimit { name: entry.name });
        };
        if end > ADDRESS_LIMIT {
            return Err(LoadError::AddressLimit { name: entry.name });
        }
        ranges.push((entry.base.get(), end, entry.name));
    }
    for left in 0..ranges.len() {
        for right in (left + 1)..ranges.len() {
            let overlap = ranges[left].0 < ranges[right].1 && ranges[right].0 < ranges[left].1;
            if overlap {
                return Err(LoadError::Overlap {
                    name: ranges[right].2,
                });
            }
        }
    }
    Ok(())
}
