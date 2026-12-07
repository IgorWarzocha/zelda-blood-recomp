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

    /// True when this access point belongs to a shader draw or compute launch.
    pub fn is_launch(&self) -> bool {
        self.launch_owner().is_some()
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

    /// Precomputed `(envelope, buckets, has_writes)` for a complete `Launch`
    /// access point, avoiding per-`PhysicalAccess` iteration during alias finalization.
    #[inline]
    pub fn launch_summary(&self) -> Option<(Option<Range<u64>>, [u64; 4], bool)> {
        let Owner::Launch(launch) = &self.0 else {
            return None;
        };
        let summary = launch.guest_summary();
        if !summary.known_complete {
            return None;
        }
        let envelope = summary
            .has_envelope
            .then_some(summary.min_addr..summary.max_addr);
        Some((envelope, summary.buckets, summary.writes))
    }

    /// Visit the pre-recorded `GuestOrigin::pool_serial` values for every
    /// guest-origin buffer access in a `Launch`, avoiding `pool_phys` binary
    /// searches in `AliasPoints::finalize`. Returns `false` if any guest access
    /// lacks a recorded pool serial.
    pub fn visit_launch_pool_serials(&self, mut accept: impl FnMut(u64) -> bool) -> bool {
        let Owner::Launch(launch) = &self.0 else {
            return false;
        };
        for group in launch.input_groups() {
            if !group.has_guest_access() {
                continue;
            }
            let Some(pools) = group.guest_pools() else {
                return false;
            };
            for &serial in pools {
                if !accept(serial) {
                    return false;
                }
            }
        }
        for operand in launch.buffer_operands() {
            if operand.span.len != 0
                && let Some(origin) = operand.span.buffer.guest_origin.get()
            {
                let start = operand.span.buffer.address + operand.span.offset;
                if origin.contains(start, operand.span.len) {
                    let Some(serial) = origin.pool_serial() else {
                        return false;
                    };
                    if !accept(serial) {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// Visit the coarse group envelopes (or per-buffer `guest_spans` if a group
    /// spans multiple pools) and buffer operands of a `Launch`, stopping early
    /// as soon as `accept` returns `false`.
    pub fn visit_launch_pool_spans(&self, mut accept: impl FnMut(u64, u64) -> bool) -> bool {
        let Owner::Launch(launch) = &self.0 else {
            return false;
        };
        for group in launch.input_groups() {
            if !group.has_guest_access() {
                continue;
            }
            let Some(env) = group.guest_envelope() else {
                return false;
            };
            if env.is_empty() {
                continue;
            }
            if accept(env.start, env.end) {
                continue;
            }
            let spans = group.guest_spans();
            if spans.len() <= 1 {
                return false;
            }
            for span in spans {
                if !span.is_empty() && !accept(span.start, span.end) {
                    return false;
                }
            }
        }
        for operand in launch.buffer_operands() {
            if operand.span.len != 0
                && let Some(origin) = operand.span.buffer.guest_origin.get()
            {
                let start = operand.span.buffer.address + operand.span.offset;
                if origin.contains(start, operand.span.len)
                    && !accept(start, start + operand.span.len)
                {
                    return false;
                }
            }
        }
        true
    }

    /// Visit the precomputed 2 MiB `(seg, bits)` guest chunk segments for every
    /// `Group` in `launch.input_groups()` and every guest-origin `operand` in
    /// `launch.buffer_operands()`. Returns `true` when `self` is a complete
    /// `Owner::Launch` and every segment was accepted.
    pub fn visit_launch_guest_chunks(&self, mut accept: impl FnMut(u64, u64) -> bool) -> bool {
        let Owner::Launch(launch) = &self.0 else {
            return false;
        };
        if !launch.guest_summary().known_complete {
            return false;
        }
        for group in launch.input_groups() {
            if !group.has_guest_access() {
                continue;
            }
            for &(seg, bits) in group.guest_chunks() {
                if !accept(seg, bits) {
                    return false;
                }
            }
        }
        for operand in launch.buffer_operands() {
            if operand.span.len != 0
                && let Some(origin) = operand.span.buffer.guest_origin.get()
            {
                let start = operand.span.buffer.address + operand.span.offset;
                if origin.contains(start, operand.span.len)
                    && !crate::physical::inputs::visit_range_guest_chunks(
                        start,
                        start + operand.span.len,
                        &mut accept,
                    )
                {
                    return false;
                }
            }
        }
        true
    }

    pub fn visit_alias_rows(
        &self,
        accepted_gen: u64,
        accepted_buckets: [u64; 4],
        pending_buckets: [u64; 4],
        accepted_pools: Option<&[u32]>,
        pending_pools: Option<&[u32]>,
        mut accepted_may_bridge: impl FnMut(Range<u64>) -> bool,
        mut pending_may_bridge: impl FnMut(Range<u64>) -> bool,
        mut visit: impl FnMut(PhysicalAccess, bool),
    ) {
        if let Owner::Launch(launch) = &self.0 {
            let summary = launch.guest_summary();
            if !summary.any_access {
                return;
            }
            let mut launch_accepted_gen = accepted_gen;
            let mut launch_accepted_buckets = accepted_buckets;
            let mut launch_pending_buckets = pending_buckets;
            if summary.known_complete {
                if launch_accepted_gen != 0 {
                    if launch.clean_accepted_gen() == launch_accepted_gen {
                        launch_accepted_gen = 0;
                        launch_accepted_buckets = [0; 4];
                    } else if !crate::physical::inputs::buckets_intersect(
                        summary.buckets,
                        launch_accepted_buckets,
                    ) || (summary.has_envelope
                        && !accepted_may_bridge(summary.min_addr..summary.max_addr))
                    {
                        launch.mark_clean_accepted(launch_accepted_gen);
                        launch_accepted_gen = 0;
                        launch_accepted_buckets = [0; 4];
                    }
                }
                if launch_pending_buckets != [0; 4]
                    && (!crate::physical::inputs::buckets_intersect(
                        summary.buckets,
                        launch_pending_buckets,
                    ) || (summary.has_envelope
                        && !pending_may_bridge(summary.min_addr..summary.max_addr)))
                {
                    launch_pending_buckets = [0; 4];
                }
                if !summary.writes && launch_accepted_gen == 0 && launch_pending_buckets == [0; 4] {
                    return;
                }
            }
            let has_pending = launch_pending_buckets != [0; 4];
            let has_accepted = launch_accepted_gen != 0;
            let query = crate::physical::inputs::AliasQuery {
                accepted_gen: launch_accepted_gen,
                accepted_buckets: launch_accepted_buckets,
                pending_buckets: launch_pending_buckets,
                accepted_pools,
                pending_pools,
                has_pending,
            };
            let mut live = |span: &Span, write, bridge| {
                if let Some(origin) = span.buffer.guest_origin.get() {
                    let value = launch_access(span, write);
                    if origin.contains(value.address, value.size) {
                        visit(value, bridge);
                    }
                }
            };
            let mut any_accepted_hit = false;
            launch.visit_input_groups(|group| {
                any_accepted_hit |= group.visit_alias_rows(
                    &query,
                    &mut accepted_may_bridge,
                    &mut pending_may_bridge,
                    &mut live,
                );
            });
            for operand in launch.buffer_operands() {
                if let Some(origin) = operand.span.buffer.guest_origin.get() {
                    let write = operand.scope.write;
                    let pool_serial = origin.pool_serial();
                    let operand_pending = has_pending
                        && pending_pools.is_none_or(|counts| {
                            pool_serial
                                .is_none_or(|s| counts.get(s as usize).copied().unwrap_or(0) != 0)
                        });
                    let operand_accepted = has_accepted
                        && accepted_pools.is_none_or(|counts| {
                            pool_serial
                                .is_none_or(|s| counts.get(s as usize).copied().unwrap_or(0) != 0)
                        });
                    if !write && !operand_pending && !operand_accepted {
                        continue;
                    }
                    let value = launch_access(&operand.span, write);
                    if origin.contains(value.address, value.size) {
                        let end = value.address + value.size;
                        let bridge = if operand_accepted || operand_pending {
                            let op_buckets =
                                crate::physical::inputs::range_buckets(value.address, end);
                            let pend_hit = operand_pending
                                && crate::physical::inputs::buckets_intersect(
                                    op_buckets,
                                    launch_pending_buckets,
                                )
                                && pending_may_bridge(value.address..end);
                            let acc_hit = operand_accepted
                                && crate::physical::inputs::buckets_intersect(
                                    op_buckets,
                                    launch_accepted_buckets,
                                )
                                && accepted_may_bridge(value.address..end);
                            any_accepted_hit |= acc_hit;
                            pend_hit || acc_hit
                        } else {
                            false
                        };
                        if bridge || value.write {
                            visit(value, bridge);
                        }
                    }
                }
            }
            if summary.known_complete && has_accepted && !any_accepted_hit {
                launch.mark_clean_accepted(launch_accepted_gen);
            }
        } else {
            let has_pending = pending_buckets != [0; 4];
            let has_accepted = accepted_gen != 0;
            for row in self.rows() {
                let value = row.access;
                if let Some(origin) = row.origin.as_ref()
                    && origin.contains(value.address, value.size)
                {
                    let pool_serial = origin.pool_serial();
                    let row_pending = has_pending
                        && pending_pools.is_none_or(|counts| {
                            pool_serial
                                .is_none_or(|s| counts.get(s as usize).copied().unwrap_or(0) != 0)
                        });
                    let row_accepted = has_accepted
                        && accepted_pools.is_none_or(|counts| {
                            pool_serial
                                .is_none_or(|s| counts.get(s as usize).copied().unwrap_or(0) != 0)
                        });
                    if !value.write && !row_pending && !row_accepted {
                        continue;
                    }
                    let end = value.address + value.size;
                    let bridge = (row_pending && pending_may_bridge(value.address..end))
                        || (row_accepted && accepted_may_bridge(value.address..end));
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
