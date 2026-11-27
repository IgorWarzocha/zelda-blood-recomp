//! Operation ranges borrow the original immutable physical row book.
use super::ordered::{PhysicalAccess, Positioned};
use crate::{allocation::Span, execute::Launch, hazards::UseRef};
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
        self.launch_owner()
            .into_iter()
            .flat_map(Launch::buffer_uses)
    }

    pub(super) fn launch_owner(&self) -> Option<&Launch> {
        match &self.0 {
            Owner::Launch(launch) => Some(launch),
            _ => None,
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = PhysicalAccess> + Clone + '_ {
        self.rows()
            .iter()
            .map(|row| row.access)
            .chain(self.uses().filter_map(|u| {
                u.span
                    .buffer
                    .guest_origin
                    .get()
                    .map(|_| launch_access(u.span, u.scope.write))
            }))
    }

    /// The same immutable writer superset used by the Source publication.
    /// It is not a finding that a pool is currently registered or written.
    pub fn potential_writers(&self) -> impl Iterator<Item = PhysicalAccess> + Clone + '_ {
        self.rows()
            .iter()
            .map(|row| row.access)
            .filter(|access| access.write)
            .chain(
                self.launch_owner()
                    .filter(|launch| launch.buffer_scope().scope.write)
                    .into_iter()
                    .flat_map(|launch| {
                        launch
                            .input_groups()
                            .flat_map(|group| group.guest_write_rows())
                            .chain(launch.buffer_operands().iter().filter_map(|operand| {
                                (operand.scope.write
                                    && operand.span.buffer.guest_origin.get().is_some())
                                .then_some(&operand.span)
                            }))
                            .map(|span| launch_access(span, true))
                    }),
            )
    }

    pub fn is_empty(&self) -> bool {
        self.iter().next().is_none()
    }

    pub fn visit_alias_rows(
        &self,
        mut may_bridge: impl FnMut(Range<u64>) -> bool,
        mut visit: impl FnMut(PhysicalAccess, bool),
    ) {
        if let Owner::Launch(launch) = &self.0 {
            let mut live = |span: &Span, write, bridge| {
                if let Some(origin) = span.buffer.guest_origin.get() {
                    let value = launch_access(span, write);
                    if origin.contains(value.address, value.size) {
                        visit(value, bridge);
                    }
                }
            };
            for group in launch.input_groups() {
                group.visit_alias_rows(&mut may_bridge, &mut live);
            }
            for operand in launch.buffer_operands() {
                live(&operand.span, operand.scope.write, true);
            }
        } else {
            for row in self.rows() {
                let value = row.access;
                if row
                    .origin
                    .as_ref()
                    .is_some_and(|origin| origin.contains(value.address, value.size))
                {
                    visit(value, true);
                }
            }
        }
    }
}

fn launch_access(span: &Span, write: bool) -> PhysicalAccess {
    PhysicalAccess {
        address: span.buffer.address + span.offset,
        size: span.len,
        read: true,
        write,
        overwrite: false,
    }
}
