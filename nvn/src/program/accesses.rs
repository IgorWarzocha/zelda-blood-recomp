//! Operation ranges borrow the original immutable physical row book.
use super::ordered::{PhysicalAccess, Positioned};
use crate::{execute::Launch, hazards::UseRef};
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
pub struct PhysicalAccesses(Owner);

#[derive(Default)]
enum Owner {
    #[default]
    Empty,
    Recording(Arc<Rows>, Range<usize>),
    Launch(Arc<Launch>),
}

impl PhysicalAccesses {
    pub(super) fn view(rows: &Arc<Rows>, range: Range<usize>) -> Self {
        debug_assert!(range.start <= range.end && range.end <= rows.len());
        if range.is_empty() {
            Self::default()
        } else {
            Self(Owner::Recording(rows.clone(), range))
        }
    }

    pub(crate) fn launch(launch: &Arc<Launch>) -> Self {
        // Source owns this metadata beside the same Op::Launch. The loan
        // cannot extend executable or descriptor lifetime beyond that source.
        Self(Owner::Launch(launch.clone()))
    }

    fn rows(&self) -> &[Positioned] {
        match &self.0 {
            Owner::Recording(rows, range) => &rows[range.clone()],
            _ => &[],
        }
    }

    fn uses(&self) -> impl Iterator<Item = UseRef<'_>> + Clone {
        let uses = match &self.0 {
            Owner::Launch(uses) => Some(uses),
            _ => None,
        };
        uses.into_iter().flat_map(|launch| launch.buffer_uses())
    }

    pub fn iter(&self) -> impl Iterator<Item = PhysicalAccess> + Clone + '_ {
        self.rows().iter().map(|row| row.access).chain(
            self.uses()
                .filter_map(|u| u.span.buffer.guest_origin.get().map(|_| launch_access(u))),
        )
    }

    pub fn is_empty(&self) -> bool {
        self.iter().next().is_none()
    }

    pub fn guest_physical(&self) -> impl Iterator<Item = PhysicalAccess> + Clone + '_ {
        self.guest(false)
    }

    pub fn guest_writes(&self) -> impl Iterator<Item = PhysicalAccess> + Clone + '_ {
        self.guest(true)
    }

    fn guest(&self, writers: bool) -> impl Iterator<Item = PhysicalAccess> + Clone + '_ {
        let recording = self.rows().iter().filter_map(move |row| {
            let value = row.access;
            if writers && !value.write {
                return None;
            }
            row.origin
                .as_ref()
                .filter(|origin| origin.contains(value.address, value.size))
                .map(|_| value)
        });
        recording.chain(self.uses().filter_map(move |u| {
            if writers && !u.scope.write {
                return None;
            }
            let origin = u.span.buffer.guest_origin.get()?;
            let value = launch_access(u);
            origin.contains(value.address, value.size).then_some(value)
        }))
    }
}

fn launch_access(u: UseRef<'_>) -> PhysicalAccess {
    PhysicalAccess {
        address: u.span.buffer.address + u.span.offset,
        size: u.span.len,
        read: true,
        write: u.scope.write,
        overwrite: false,
    }
}
