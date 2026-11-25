//! Selector safety uses immutable writer geometry, never current byte authority.
//! Retain image geometry once and nominate only exact intersecting writers.
use super::*;
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct ImageWriters(Box<[Entry]>);

struct Entry {
    geometry: Arc<AliasGeometry>,
    start: u64,
    end: u64,
    prefix_end: u64,
}

impl ImageWriters {
    pub(super) fn new<'a>(accesses: impl Iterator<Item = &'a Access>) -> Self {
        let mut seen = HashSet::new();
        let mut entries: Vec<_> = accesses
            .filter(|access| access.write)
            .filter_map(|access| {
                let geometry = &access.image.geometry;
                if !seen.insert(Arc::as_ptr(geometry) as usize) {
                    return None;
                }
                Some(Entry {
                    geometry: geometry.clone(),
                    start: geometry.ranges.first()?.start,
                    end: geometry.ranges.last()?.end,
                    prefix_end: 0,
                })
            })
            .collect();
        entries.sort_unstable_by_key(|entry| entry.start);
        let mut end = 0;
        for entry in &mut entries {
            end = end.max(entry.end);
            entry.prefix_end = end;
        }
        Self(entries.into_boxed_slice())
    }

    pub(super) fn blocks(&self, at: u64) -> bool {
        let Some(end) = at.checked_add(4) else {
            return true;
        };
        let last = self.0.partition_point(|entry| entry.start < end);
        let first = self.0[..last].partition_point(|entry| entry.prefix_end <= at);
        self.0[first..last].iter().any(|entry| {
            entry.end > at && replicas::geometry_intersects(&entry.geometry, &(at..end))
        })
    }
}

/// The immutable physical writer superset can only deny optional selection.
/// Actual alias operations still qualify current guest registration per row.
pub(super) struct RawWriters(Box<[Range<u64>]>);

impl RawWriters {
    pub(super) fn new(raw: impl Iterator<Item = nvn::PhysicalAccess>) -> Self {
        let mut ranges = raw
            .filter(|access| access.write)
            .map(|access| access.address..access.address + access.size)
            .collect();
        writes::coalesce(&mut ranges);
        Self(ranges.into_boxed_slice())
    }

    pub(super) fn blocks(&self, at: u64) -> bool {
        let Some(end) = at.checked_add(4) else {
            return true;
        };
        let first = self.0.partition_point(|range| range.end <= at);
        self.0.get(first).is_some_and(|range| range.start < end)
    }
}
