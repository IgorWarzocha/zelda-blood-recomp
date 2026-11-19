//! Checked logical mappings for live ranges absent from immutable packet rows.
use super::*;
use crate::native::virtual_pool::Pools;

#[derive(Default)]
pub(super) struct Geometry {
    mapping: u64,
    spans: FastMap<(u64, u64), Span>,
}

impl Geometry {
    pub(super) fn resolve(&mut self, catalog: &Pools, range: Range) -> Result<Span, Error> {
        let mapping = catalog.mapping_generation();
        if mapping != self.mapping {
            self.spans.clear();
            self.mapping = mapping;
        }
        let key = (range.address, range.size);
        if let Some(&span) = self.spans.get(&key) {
            return Ok(span);
        }
        // Only successful ordinary resolution becomes a cross-cut witness.
        // In particular, don't remember missing or ambiguous guest mappings.
        let span = Executor::resolve_source_span(catalog, range)?;
        if self.spans.len() >= LIMIT {
            self.spans.clear();
        }
        self.spans.insert(key, span);
        Ok(span)
    }
}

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
