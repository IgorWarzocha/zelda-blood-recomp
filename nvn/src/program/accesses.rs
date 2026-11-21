//! Operation ranges borrow the original immutable physical row book.
use super::ordered::{PhysicalAccess, Positioned};
use std::{
    ops::{Deref, Range},
    sync::Arc,
};

mod diagnostics;

/// The recording's original rows stay available to retirement during sealing
/// and to operation views after metadata publication.
pub(super) struct Rows(Vec<Positioned>);

impl Rows {
    pub(super) fn new(rows: Vec<Positioned>) -> Self {
        let owner = Self(rows);
        diagnostics::created(owner.retained_bytes());
        owner
    }

    fn retained_bytes(&self) -> usize {
        self.0.capacity() * size_of::<Positioned>() + size_of::<Self>() + 2 * size_of::<usize>()
    }

    pub(super) fn sealed(&self, views: usize) {
        diagnostics::sealed(self.0.len(), views);
    }
}

impl Deref for Rows {
    type Target = [Positioned];

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Drop for Rows {
    fn drop(&mut self) {
        diagnostics::retired(self.retained_bytes());
    }
}

/// All accesses remain available for retirement queries. Alias planning checks
/// live guest membership on the same original rows, without copying a second
/// vector or cloning one registration receipt per copied interval.
#[derive(Default)]
pub struct PhysicalAccesses {
    rows: Option<Arc<Rows>>,
    range: Range<usize>,
}

impl PhysicalAccesses {
    pub(super) fn view(rows: &Arc<Rows>, range: Range<usize>) -> Self {
        debug_assert!(range.start <= range.end && range.end <= rows.len());
        if range.is_empty() {
            Self::default()
        } else {
            Self {
                rows: Some(rows.clone()),
                range,
            }
        }
    }

    fn rows(&self) -> &[Positioned] {
        self.rows
            .as_ref()
            .map_or(&[], |rows| &rows[self.range.clone()])
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = &PhysicalAccess> {
        self.rows().iter().map(|row| &row.access)
    }

    pub fn is_empty(&self) -> bool {
        self.range.is_empty()
    }

    pub fn guest_physical(&self) -> impl Iterator<Item = PhysicalAccess> + '_ {
        self.rows().iter().filter_map(|row| {
            let value = row.access;
            row.origin
                .as_ref()
                .filter(|origin| origin.contains(value.address, value.size))
                .map(|_| value)
        })
    }
}
