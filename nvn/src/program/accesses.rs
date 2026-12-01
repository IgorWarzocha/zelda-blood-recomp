//! Operation ranges borrow the original immutable physical row book.
use super::ordered::{PhysicalAccess, Positioned};
use crate::{allocation::Span, execute::Launch, hazards::UseRef};
use std::{
    ops::{Deref, Range},
    sync::Arc,
};

/// The recording's original rows stay available to retirement during sealing
/// and to operation views after metadata publication.
pub(super) struct Rows(Vec<Positioned>);

impl Rows {
    pub(super) fn new(rows: Vec<Positioned>) -> Self {
        Self(rows)
    }
}

impl Deref for Rows {
    type Target = [Positioned];

    fn deref(&self) -> &Self::Target {
        &self.0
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
        match &self.0 {
            Owner::Empty => true,
            Owner::Recording(rows, range) => rows[range.clone()].is_empty(),
            Owner::Launch(launch) => !launch.guest_summary().any_access,
        }
    }

    pub fn visit_alias_rows(
        &self,
        live_buckets: [u64; 4],
        mut may_bridge: impl FnMut(Range<u64>) -> bool,
        mut visit: impl FnMut(PhysicalAccess, bool),
    ) {
        if let Owner::Launch(launch) = &self.0 {
            let summary = launch.guest_summary();
            if !summary.any_access {
                return;
            }
            if summary.known_complete && !summary.writes {
                if !crate::physical::inputs::buckets_intersect(summary.buckets, live_buckets) {
                    return;
                }
                if summary.has_envelope && !may_bridge(summary.min_addr..summary.max_addr) {
                    return;
                }
            }
            let mut live = |span: &Span, write, bridge| {
                if let Some(origin) = span.buffer.guest_origin.get() {
                    let value = launch_access(span, write);
                    if origin.contains(value.address, value.size) {
                        visit(value, bridge);
                    }
                }
            };
            for group in launch.input_groups() {
                group.visit_alias_rows(live_buckets, &mut may_bridge, &mut live);
            }
            for operand in launch.buffer_operands() {
                if let Some(origin) = operand.span.buffer.guest_origin.get() {
                    let value = launch_access(&operand.span, operand.scope.write);
                    if origin.contains(value.address, value.size) {
                        let end = value.address + value.size;
                        let bridge = crate::physical::inputs::buckets_intersect(
                            crate::physical::inputs::range_buckets(value.address, end),
                            live_buckets,
                        ) && may_bridge(value.address..end);
                        if bridge || value.write {
                            visit(value, bridge);
                        }
                    }
                }
            }
        } else {
            for row in self.rows() {
                let value = row.access;
                if row
                    .origin
                    .as_ref()
                    .is_some_and(|origin| origin.contains(value.address, value.size))
                {
                    let bridge = may_bridge(value.address..value.address + value.size);
                    if bridge || value.write {
                        visit(value, bridge);
                    }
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
