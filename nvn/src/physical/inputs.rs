//! Original immutable input groups retain their geometry and admission recipe.
//! Composition borrows those groups instead of rebuilding each physical row.
use super::{PhysicalReadRole, PhysicalSlice, PhysicalUse};
use crate::{commands::LogicalUse, footprint::Footprint};
use std::{
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

mod plan;
use plan::Plan;

#[derive(Clone, Default)]
pub struct PhysicalInputs {
    groups: Inputs,
    private_slabs: [Option<Arc<crate::allocation::Buffer>>; 3],
}

/// A launch lends each completed stage's groups in original order instead of
/// flattening them into another allocation. Compute and internal helpers use
/// the first slot.
#[derive(Clone, Default)]
pub struct ShaderInputs([PhysicalInputs; 4]);

impl ShaderInputs {
    pub fn stages(stages: [PhysicalInputs; 4]) -> Self {
        Self(stages)
    }

    pub(crate) fn len(&self) -> usize {
        self.0.iter().map(PhysicalInputs::len).sum()
    }

    pub fn iter(&self) -> impl Iterator<Item = &PhysicalUse> + Clone {
        self.0.iter().flat_map(PhysicalInputs::iter)
    }

    pub(crate) fn products(&self) -> impl Iterator<Item = &PhysicalInputs> + Clone {
        self.0.iter()
    }
}

impl From<PhysicalInputs> for ShaderInputs {
    fn from(input: PhysicalInputs) -> Self {
        let mut stages = Self::default();
        stages.0[0] = input;
        stages
    }
}

impl From<Vec<PhysicalUse>> for ShaderInputs {
    fn from(rows: Vec<PhysicalUse>) -> Self {
        Self::from(PhysicalInputs::from(rows))
    }
}

#[derive(Clone, Default)]
enum Inputs {
    #[default]
    Empty,
    One(Arc<Group>),
    Two([Arc<Group>; 2], usize),
    Three([Arc<Group>; 3], usize),
    Four([Arc<Group>; 4], usize),
    Joined(Arc<[Arc<Group>]>, usize),
}

pub(crate) enum GroupRows {
    One(PhysicalUse),
    Many(Box<[PhysicalUse]>),
}

impl GroupRows {
    #[inline]
    pub(crate) fn as_slice(&self) -> &[PhysicalUse] {
        match self {
            Self::One(row) => std::slice::from_ref(row),
            Self::Many(rows) => rows,
        }
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::One(_) => 1,
            Self::Many(rows) => rows.len(),
        }
    }

    #[inline]
    pub(crate) fn last(&self) -> Option<&PhysicalUse> {
        match self {
            Self::One(row) => Some(row),
            Self::Many(rows) => rows.last(),
        }
    }

    #[inline]
    pub(crate) fn iter(&self) -> std::slice::Iter<'_, PhysicalUse> {
        self.as_slice().iter()
    }
}

impl<'a> IntoIterator for &'a GroupRows {
    type Item = &'a PhysicalUse;
    type IntoIter = std::slice::Iter<'a, PhysicalUse>;
    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.as_slice().iter()
    }
}

pub(crate) struct Group {
    pub rows: GroupRows,
    plan: Option<Box<Plan>>,
    guest_span: Option<(Range<u64>, bool)>,
    guest_envelope: Option<Range<u64>>,
    guest_buckets: [u64; 4],
    guest_pools: [u64; 4],
    guest_pools_len: u8,
    guest_pools_complete: bool,
    clean_image_gen: AtomicU64,
    has_guest_access: bool,
    pure_private: bool,
}

fn collect_guest_pools(rows: &[PhysicalUse]) -> ([u64; 4], u8, bool) {
    let mut pools = [0u64; 4];
    let mut len = 0usize;
    for row in rows {
        if !plan::effect(row) || row.range.size() == 0 {
            continue;
        }
        let Some(origin) = row.range.span.buffer.guest_origin.get() else {
            continue;
        };
        let Some(serial) = origin.pool_serial() else {
            return (pools, len as u8, false);
        };
        if !pools[..len].contains(&serial) {
            if len == pools.len() {
                return (pools, len as u8, false);
            }
            pools[len] = serial;
            len += 1;
        }
    }
    (pools, len as u8, true)
}

/// 256-bit conservative address-bucket mask (16 MiB per bit, covering 4 GiB without wraparound).
#[inline]
pub(crate) fn range_buckets(start: u64, end: u64) -> [u64; 4] {
    if start >= end {
        return [0; 4];
    }
    const SHIFT: u32 = 24;
    let first = start >> SHIFT;
    let last = (end - 1) >> SHIFT;
    if first == last {
        let idx = (first & 255) as usize;
        let mut mask = [0u64; 4];
        mask[idx >> 6] = 1u64 << (idx & 63);
        return mask;
    }
    if last - first >= 255 {
        return [u64::MAX; 4];
    }
    let mut mask = [0u64; 4];
    for b in first..=last {
        let idx = (b & 255) as usize;
        mask[idx >> 6] |= 1u64 << (idx & 63);
    }
    mask
}

#[inline]
pub(crate) fn buckets_or(a: [u64; 4], b: [u64; 4]) -> [u64; 4] {
    [a[0] | b[0], a[1] | b[1], a[2] | b[2], a[3] | b[3]]
}

#[inline]
pub(crate) fn buckets_intersect(a: [u64; 4], b: [u64; 4]) -> bool {
    ((a[0] & b[0]) | (a[1] & b[1]) | (a[2] & b[2]) | (a[3] & b[3])) != 0
}

fn spans_buckets(spans: &[Range<u64>]) -> [u64; 4] {
    let mut mask = [0u64; 4];
    for span in spans {
        mask = buckets_or(mask, range_buckets(span.start, span.end));
    }
    mask
}

#[inline]
fn is_pure_private(row: &PhysicalUse) -> bool {
    !row.write
        && row.range.is_private_data()
        && !row.range.writable
        && matches!(row.range.origin, super::Origin::Anonymous)
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Effects {
    pub shader_writes: bool,
    pub present: bool,
    pub write: bool,
    pub conditional_write: bool,
}

impl Effects {
    pub fn of(input: &PhysicalUse) -> Self {
        let present = plan::effect(input);
        Self {
            shader_writes: input.write,
            present,
            write: present && input.write,
            conditional_write: present && input.write && input.range.span.buffer.conditional,
        }
    }

    pub fn join(&mut self, other: Self) {
        self.shader_writes |= other.shader_writes;
        self.present |= other.present;
        self.write |= other.write;
        self.conditional_write |= other.conditional_write;
    }
}

impl Group {
    /// A successful loan retains the effects from the original admission walk.
    pub fn admit(
        self: &Arc<Self>,
        recorder: &mut crate::Recorder<'_>,
    ) -> Result<Option<Effects>, crate::Error> {
        if self.pure_private {
            if !Arc::ptr_eq(recorder.ctx, &self.rows.as_slice()[0].range.span.buffer.ctx) {
                return Err(crate::Error::WrongDevice);
            }
            return Ok(Some(Effects::default()));
        }
        if let [row] = self.rows.as_slice() {
            if !recorder.footprint.has_group(self) {
                recorder.admit_physical(&row.range, true, row.write, false)?;
                self.remember(recorder);
            }
            return Ok(Some(Effects::of(row)));
        }
        let Some(plan) = self.plan.as_deref() else {
            return Ok(None);
        };
        if !recorder.footprint.has_group(self) {
            plan.admit(recorder)?;
            self.remember(recorder);
            if !plan.logical.is_empty() {
                if let Some(journal) = recorder.detached.as_deref_mut() {
                    journal.uses.push(LogicalUse::Group(self.clone()));
                } else {
                    self.apply_logical(recorder.footprint);
                }
            }
        }
        Ok(Some(plan.scope))
    }

    fn remember(self: &Arc<Self>, recorder: &mut crate::Recorder<'_>) {
        // These groups only read and may write. Prior complete overwrites can
        // only grow, so later visits cannot contribute new input or writes.
        let key = recorder.footprint.remember_group(self);
        if let Some(journal) = recorder.detached.as_deref_mut() {
            journal.new_inputs.push(key);
        }
    }

    pub(crate) fn apply_logical(&self, footprint: &mut Footprint) {
        let plan = self.plan.as_deref().expect("admitted input plan");
        footprint.use_group(&plan.logical);
    }

    pub fn effect_rows(&self) -> impl Iterator<Item = (&crate::allocation::Span, bool)> + Clone {
        let (effects, rows): (&[plan::Effect], &[PhysicalUse]) = if self.pure_private {
            (&[], &[])
        } else {
            match self.plan.as_deref() {
                Some(plan) => (&plan.effects, &[]),
                None => (&[], self.rows.as_slice()),
            }
        };
        effects
            .iter()
            .map(|effect| (&effect.span, effect.write))
            .chain(
                rows.iter()
                    .filter(|row| plan::effect(row))
                    .map(|row| (&row.range.span, row.write)),
            )
    }

    #[inline]
    pub(crate) fn try_visit_effect_rows<B>(
        &self,
        mut visit: impl FnMut(&crate::allocation::Span, bool) -> std::ops::ControlFlow<B>,
    ) -> std::ops::ControlFlow<B> {
        if self.pure_private {
            return std::ops::ControlFlow::Continue(());
        }
        if let Some(plan) = self.plan.as_deref() {
            for effect in &plan.effects {
                visit(&effect.span, effect.write)?;
            }
        } else {
            for row in self.rows.as_slice() {
                if plan::effect(row) {
                    visit(&row.range.span, row.write)?;
                }
            }
        }
        std::ops::ControlFlow::Continue(())
    }

    pub(crate) fn guest_write_rows(
        &self,
    ) -> impl Iterator<Item = &crate::allocation::Span> + Clone {
        let may_write = if let Some(plan) = self.plan.as_deref() {
            plan.guest_writes
        } else if self.rows.len() == 1 {
            self.guest_span.as_ref().is_some_and(|(_, write)| *write)
        } else {
            true
        };
        may_write
            .then(|| self.effect_rows())
            .into_iter()
            .flatten()
            .filter_map(|(span, write)| {
                (write && span.buffer.guest_origin.get().is_some()).then_some(span)
            })
    }

    #[inline]
    pub(crate) fn has_guest_access(&self) -> bool {
        self.has_guest_access
    }

    #[inline]
    pub(crate) fn guest_envelope(&self) -> Option<&Range<u64>> {
        self.guest_envelope
            .as_ref()
            .or_else(|| self.guest_span.as_ref().map(|(span, _)| span))
    }

    #[inline]
    pub(crate) fn guest_buckets(&self) -> [u64; 4] {
        self.guest_buckets
    }

    #[inline]
    pub(crate) fn guest_spans(&self) -> &[Range<u64>] {
        match self.plan.as_deref() {
            Some(plan) => &plan.guest_spans,
            None => &[],
        }
    }

    #[inline]
    pub(crate) fn guest_pools(&self) -> Option<&[u64]> {
        self.guest_pools_complete
            .then_some(&self.guest_pools[..usize::from(self.guest_pools_len)])
    }

    #[inline]
    pub(crate) fn has_guest_writes(&self) -> bool {
        if let Some(plan) = self.plan.as_deref() {
            plan.guest_writes
        } else if self.rows.len() == 1 {
            self.guest_span.as_ref().is_some_and(|(_, write)| *write)
        } else {
            self.has_guest_access
        }
    }

    #[inline]
    fn pools_clean(&self, pool_counts: Option<&[u32]>) -> bool {
        let Some(counts) = pool_counts else {
            return false;
        };
        self.guest_pools_complete
            && self.guest_pools[..usize::from(self.guest_pools_len)]
                .iter()
                .all(|&serial| counts.get(serial as usize).copied().unwrap_or(0) == 0)
    }

    /// An envelope can prove there is no representation bridge, never that
    /// bytes are covered or that a guest pool is still registered.
    pub(crate) fn visit_alias_rows(
        &self,
        accepted_gen: u64,
        accepted_buckets: [u64; 4],
        pending_buckets: [u64; 4],
        accepted_pools: Option<&[u32]>,
        pending_pools: Option<&[u32]>,
        accepted_may_bridge: &mut impl FnMut(Range<u64>) -> bool,
        pending_may_bridge: &mut impl FnMut(Range<u64>) -> bool,
        mut visit: impl FnMut(&crate::allocation::Span, bool, bool),
    ) {
        if !self.has_guest_access {
            return;
        }
        if let Some(plan) = self.plan.as_deref() {
            let spans = plan.guest_spans.as_ref();
            if spans.is_empty() {
                return;
            }
            let read_only = !plan.guest_writes;
            let mut accepted_clean = accepted_gen == 0
                || (read_only && self.clean_image_gen.load(Ordering::Relaxed) == accepted_gen)
                || self.pools_clean(accepted_pools);
            if !accepted_clean && !buckets_intersect(self.guest_buckets, accepted_buckets) {
                if read_only {
                    self.clean_image_gen.store(accepted_gen, Ordering::Relaxed);
                }
                accepted_clean = true;
            }
            let pending_clean = !buckets_intersect(self.guest_buckets, pending_buckets)
                || self.pools_clean(pending_pools);
            if accepted_clean && pending_clean {
                if !read_only {
                    for effect in &plan.effects {
                        if effect.guest_span != u32::MAX && effect.write {
                            visit(&effect.span, true, false);
                        }
                    }
                }
                return;
            }
            if spans.len() == 1 {
                let span = &spans[0];
                let accepted_hit = !accepted_clean && accepted_may_bridge(span.clone());
                if !accepted_clean && !accepted_hit && read_only {
                    self.clean_image_gen.store(accepted_gen, Ordering::Relaxed);
                }
                let bridge = accepted_hit || (!pending_clean && pending_may_bridge(span.clone()));
                if !bridge && read_only {
                    return;
                }
                for effect in &plan.effects {
                    if effect.guest_span != u32::MAX && (bridge || effect.write) {
                        visit(&effect.span, effect.write, bridge);
                    }
                }
                return;
            }
            if let Some(envelope) = &self.guest_envelope
                && !accepted_clean
                && !accepted_may_bridge(envelope.clone())
            {
                if read_only {
                    self.clean_image_gen.store(accepted_gen, Ordering::Relaxed);
                }
                accepted_clean = true;
            }
            let mut pending_active = !pending_clean;
            if pending_active
                && let Some(envelope) = &self.guest_envelope
                && !pending_may_bridge(envelope.clone())
            {
                pending_active = false;
            }
            if accepted_clean && !pending_active {
                if !read_only {
                    for effect in &plan.effects {
                        if effect.guest_span != u32::MAX && effect.write {
                            visit(&effect.span, true, false);
                        }
                    }
                }
                return;
            }
            let mut any_accepted_hit = false;
            let mut any_bridge = false;
            let mut mask = 0u64;
            let mut overflow = Vec::new();
            if spans.len() <= 64 {
                for (i, span) in spans.iter().enumerate() {
                    let span_buckets = range_buckets(span.start, span.end);
                    let acc_hit = !accepted_clean
                        && buckets_intersect(span_buckets, accepted_buckets)
                        && accepted_may_bridge(span.clone());
                    any_accepted_hit |= acc_hit;
                    let hit = acc_hit
                        || (pending_active
                            && buckets_intersect(span_buckets, pending_buckets)
                            && pending_may_bridge(span.clone()));
                    if hit {
                        mask |= 1u64 << i;
                        any_bridge = true;
                    }
                }
            } else {
                overflow.resize(spans.len(), false);
                for (i, span) in spans.iter().enumerate() {
                    let span_buckets = range_buckets(span.start, span.end);
                    let acc_hit = !accepted_clean
                        && buckets_intersect(span_buckets, accepted_buckets)
                        && accepted_may_bridge(span.clone());
                    any_accepted_hit |= acc_hit;
                    let hit = acc_hit
                        || (pending_active
                            && buckets_intersect(span_buckets, pending_buckets)
                            && pending_may_bridge(span.clone()));
                    if hit {
                        overflow[i] = true;
                        any_bridge = true;
                    }
                }
            }
            if !accepted_clean && !any_accepted_hit && read_only {
                self.clean_image_gen.store(accepted_gen, Ordering::Relaxed);
            }
            if !any_bridge && read_only {
                return;
            }
            for effect in &plan.effects {
                let idx = effect.guest_span as usize;
                if idx == u32::MAX as usize {
                    continue;
                }
                let bridge = if overflow.is_empty() {
                    (mask & (1u64 << idx)) != 0
                } else {
                    overflow[idx]
                };
                if bridge || effect.write {
                    visit(&effect.span, effect.write, bridge);
                }
            }
        } else if let [row] = self.rows.as_slice() {
            if let Some((span, write)) = &self.guest_span {
                let read_only = !*write;
                let mut accepted_clean = accepted_gen == 0
                    || (read_only && self.clean_image_gen.load(Ordering::Relaxed) == accepted_gen)
                    || self.pools_clean(accepted_pools);
                if !accepted_clean && !buckets_intersect(self.guest_buckets, accepted_buckets) {
                    if read_only {
                        self.clean_image_gen.store(accepted_gen, Ordering::Relaxed);
                    }
                    accepted_clean = true;
                }
                let pending_clean = !buckets_intersect(self.guest_buckets, pending_buckets)
                    || self.pools_clean(pending_pools);
                let accepted_hit = !accepted_clean && accepted_may_bridge(span.clone());
                if !accepted_clean && !accepted_hit && read_only {
                    self.clean_image_gen.store(accepted_gen, Ordering::Relaxed);
                }
                let bridge = accepted_hit || (!pending_clean && pending_may_bridge(span.clone()));
                if bridge || *write {
                    visit(&row.range.span, *write, bridge);
                }
            }
        } else {
            // Diagnostic and rejected multi-row plans keep the exact visit.
            for row in self.rows.as_slice() {
                if plan::effect(row) {
                    visit(&row.range.span, row.write, true);
                }
            }
        }
    }
}

fn spans_envelope(spans: &[Range<u64>]) -> Option<Range<u64>> {
    spans.iter().fold(None, |acc, span| {
        Some(match acc {
            None => span.clone(),
            Some(env) => env.start.min(span.start)..env.end.max(span.end),
        })
    })
}

impl From<Vec<PhysicalUse>> for PhysicalInputs {
    fn from(mut rows: Vec<PhysicalUse>) -> Self {
        if rows.is_empty() {
            return Self::default();
        }
        if rows.len() == 1 {
            return Self::single(rows.pop().unwrap());
        }
        let rows = rows.into_boxed_slice();
        let first_ctx = &rows[0].range.span.buffer.ctx;
        if rows
            .iter()
            .all(|row| is_pure_private(row) && Arc::ptr_eq(&row.range.span.buffer.ctx, first_ctx))
        {
            return Self::from_groups(Inputs::One(Arc::new(Group {
                rows: GroupRows::Many(rows),
                plan: None,
                guest_span: None,
                guest_envelope: None,
                guest_buckets: [0; 4],
                guest_pools: [0; 4],
                guest_pools_len: 0,
                guest_pools_complete: true,
                clean_image_gen: AtomicU64::new(0),
                has_guest_access: false,
                pure_private: true,
            })));
        }
        let plan = Plan::new(&rows).map(Box::new);
        let (guest_envelope, guest_buckets, has_guest_access) = match &plan {
            Some(plan) => (
                spans_envelope(&plan.guest_spans),
                spans_buckets(&plan.guest_spans),
                !plan.guest_spans.is_empty(),
            ),
            None => (
                None,
                [u64::MAX; 4],
                rows.iter().any(|row| {
                    plan::effect(row) && row.range.span.buffer.guest_origin.get().is_some()
                }),
            ),
        };
        let (guest_pools, guest_pools_len, guest_pools_complete) = if has_guest_access {
            collect_guest_pools(&rows)
        } else {
            ([0; 4], 0, true)
        };
        Self::from_groups(Inputs::One(Arc::new(Group {
            rows: GroupRows::Many(rows),
            plan,
            guest_span: None,
            guest_envelope,
            guest_buckets,
            guest_pools,
            guest_pools_len,
            guest_pools_complete,
            clean_image_gen: AtomicU64::new(0),
            has_guest_access,
            pure_private: false,
        })))
    }
}

impl FromIterator<PhysicalUse> for PhysicalInputs {
    fn from_iter<T: IntoIterator<Item = PhysicalUse>>(rows: T) -> Self {
        rows.into_iter().collect::<Vec<_>>().into()
    }
}

impl PhysicalInputs {
    fn from_groups(groups: Inputs) -> Self {
        Self {
            groups,
            private_slabs: Default::default(),
        }
    }

    pub(crate) fn private_slabs(&self) -> &[Option<Arc<crate::allocation::Buffer>>; 3] {
        &self.private_slabs
    }

    /// Attach transient pure-private ReBAR slices inline without heap allocation.
    pub fn with_private_slices(base: &Self, slices: &[PhysicalSlice]) -> Self {
        let mut out = base.clone();
        'outer: for slice in slices {
            let pure = !slice.writable
                && slice.is_private_data()
                && matches!(slice.origin, super::Origin::Anonymous);
            if !pure {
                let tail: Self = slices
                    .iter()
                    .cloned()
                    .map(|range| PhysicalUse {
                        range,
                        write: false,
                        read_role: super::PhysicalReadRole::Private,
                    })
                    .collect();
                return Self::append(base, tail);
            }
            let buf = &slice.span.buffer;
            for slot in &mut out.private_slabs {
                match slot {
                    Some(existing) if Arc::ptr_eq(existing, buf) => continue 'outer,
                    Some(_) => {}
                    None => {
                        *slot = Some(buf.clone());
                        continue 'outer;
                    }
                }
            }
            let tail: Self = slices
                .iter()
                .cloned()
                .map(|range| PhysicalUse {
                    range,
                    write: false,
                    read_role: super::PhysicalReadRole::Private,
                })
                .collect();
            return Self::append(base, tail);
        }
        out
    }

    /// Construct a single-row group directly without allocating an intermediate `Vec`.
    pub fn single(row: PhysicalUse) -> Self {
        let pure_private = is_pure_private(&row);
        let guest_span = if !pure_private
            && plan::effect(&row)
            && row.range.span.buffer.guest_origin.get().is_some()
        {
            let start = row.range.address();
            Some((start..start + row.range.size(), row.write))
        } else {
            None
        };
        let guest_envelope = guest_span.as_ref().map(|(span, _)| span.clone());
        let guest_buckets = guest_span
            .as_ref()
            .map_or([0; 4], |(span, _)| range_buckets(span.start, span.end));
        let has_guest_access = guest_span.is_some();
        let (guest_pools, guest_pools_len, guest_pools_complete) = if has_guest_access {
            match row
                .range
                .span
                .buffer
                .guest_origin
                .get()
                .and_then(|origin| origin.pool_serial())
            {
                Some(serial) => ([serial, 0, 0, 0], 1, true),
                None => ([0; 4], 0, false),
            }
        } else {
            ([0; 4], 0, true)
        };
        Self::from_groups(Inputs::One(Arc::new(Group {
            rows: GroupRows::One(row),
            plan: None,
            guest_span,
            guest_envelope,
            guest_buckets,
            guest_pools,
            guest_pools_len,
            guest_pools_complete,
            clean_image_gen: AtomicU64::new(0),
            has_guest_access,
            pure_private,
        })))
    }

    /// Construct read-only sub-slice uses of ONE `PhysicalSlice`. When `fixed_reads`
    /// is already sorted and non-overlapping (the common shader-analysis case),
    /// builds `Group` + `Plan` directly without hashing, `Footprint`, or sorting.
    pub fn from_single_slice_reads(
        slice: &PhysicalSlice,
        fixed_reads: &[Range<u32>],
        read_role: PhysicalReadRole,
    ) -> Result<Self, crate::Error> {
        let slice_size = slice.size();
        let mut rows = Vec::with_capacity(fixed_reads.len());
        let mut sorted_disjoint = true;
        let mut prev_end = 0u64;
        for r in fixed_reads {
            let start = u64::from(r.start);
            let end = u64::from(r.end).min(slice_size);
            if start < end {
                if start < prev_end {
                    sorted_disjoint = false;
                }
                prev_end = prev_end.max(end);
                let range = if start == 0 && end == slice_size {
                    slice.clone()
                } else {
                    slice.slice(start, end - start)?
                };
                rows.push(PhysicalUse {
                    range,
                    write: false,
                    read_role,
                });
            }
        }
        if rows.is_empty() {
            return Ok(Self::default());
        }
        if rows.len() == 1 {
            return Ok(Self::single(rows.pop().unwrap()));
        }
        if !sorted_disjoint {
            return Ok(Self::from(rows));
        }
        let rows = rows.into_boxed_slice();
        if is_pure_private(&rows[0]) {
            return Ok(Self::from_groups(Inputs::One(Arc::new(Group {
                rows: GroupRows::Many(rows),
                plan: None,
                guest_span: None,
                guest_envelope: None,
                guest_buckets: [0; 4],
                guest_pools: [0; 4],
                guest_pools_len: 0,
                guest_pools_complete: true,
                clean_image_gen: AtomicU64::new(0),
                has_guest_access: false,
                pure_private: true,
            }))));
        }
        let plan = Plan::from_single_slice_reads(slice, &rows).map(Box::new);
        let (guest_envelope, guest_buckets, has_guest_access) = match &plan {
            Some(plan) => (
                spans_envelope(&plan.guest_spans),
                spans_buckets(&plan.guest_spans),
                !plan.guest_spans.is_empty(),
            ),
            None => (
                None,
                [u64::MAX; 4],
                rows.iter().any(|row| {
                    plan::effect(row) && row.range.span.buffer.guest_origin.get().is_some()
                }),
            ),
        };
        let (guest_pools, guest_pools_len, guest_pools_complete) = if has_guest_access {
            match slice
                .span
                .buffer
                .guest_origin
                .get()
                .and_then(|origin| origin.pool_serial())
            {
                Some(serial) => ([serial, 0, 0, 0], 1, true),
                None => ([0; 4], 0, false),
            }
        } else {
            ([0; 4], 0, true)
        };
        Ok(Self::from_groups(Inputs::One(Arc::new(Group {
            rows: GroupRows::Many(rows),
            plan,
            guest_span: None,
            guest_envelope,
            guest_buckets,
            guest_pools,
            guest_pools_len,
            guest_pools_complete,
            clean_image_gen: AtomicU64::new(0),
            has_guest_access,
            pure_private: false,
        }))))
    }

    #[inline]
    fn write_owned_groups(
        input: Self,
        dst: &mut [std::mem::MaybeUninit<Arc<Group>>],
        pos: &mut usize,
    ) {
        match input.groups {
            Inputs::Empty => {}
            Inputs::One(g) => {
                dst[*pos].write(g);
                *pos += 1;
            }
            Inputs::Two([a, b], _) => {
                dst[*pos].write(a);
                dst[*pos + 1].write(b);
                *pos += 2;
            }
            Inputs::Three([a, b, c], _) => {
                dst[*pos].write(a);
                dst[*pos + 1].write(b);
                dst[*pos + 2].write(c);
                *pos += 3;
            }
            Inputs::Four([a, b, c, d], _) => {
                dst[*pos].write(a);
                dst[*pos + 1].write(b);
                dst[*pos + 2].write(c);
                dst[*pos + 3].write(d);
                *pos += 4;
            }
            Inputs::Joined(groups, _) => {
                for g in groups.iter() {
                    dst[*pos].write(g.clone());
                    *pos += 1;
                }
            }
        }
    }

    #[inline]
    fn push_owned_groups(input: Self, out: &mut Vec<Arc<Group>>) {
        match input.groups {
            Inputs::Empty => {}
            Inputs::One(g) => out.push(g),
            Inputs::Two([a, b], _) => {
                out.push(a);
                out.push(b);
            }
            Inputs::Three([a, b, c], _) => {
                out.push(a);
                out.push(b);
                out.push(c);
            }
            Inputs::Four([a, b, c, d], _) => {
                out.push(a);
                out.push(b);
                out.push(c);
                out.push(d);
            }
            Inputs::Joined(groups, _) => out.extend(groups.iter().cloned()),
        }
    }

    #[inline]
    fn push_owned_small(input: Self, small: &mut [Option<Arc<Group>>; 4], idx: &mut usize) {
        match input.groups {
            Inputs::Empty => {}
            Inputs::One(g) => {
                small[*idx] = Some(g);
                *idx += 1;
            }
            Inputs::Two([a, b], _) => {
                small[*idx] = Some(a);
                small[*idx + 1] = Some(b);
                *idx += 2;
            }
            Inputs::Three([a, b, c], _) => {
                small[*idx] = Some(a);
                small[*idx + 1] = Some(b);
                small[*idx + 2] = Some(c);
                *idx += 3;
            }
            Inputs::Four([a, b, c, d], _) => {
                small[*idx] = Some(a);
                small[*idx + 1] = Some(b);
                small[*idx + 2] = Some(c);
                small[*idx + 3] = Some(d);
                *idx += 4;
            }
            Inputs::Joined(groups, _) => {
                for g in groups.iter() {
                    small[*idx] = Some(g.clone());
                    *idx += 1;
                }
            }
        }
    }

    /// Join `base` (borrowed) with owned `dynamic` items and attach transient
    /// pure-private slices inline in one pass, avoiding intermediate clones and
    /// stack zeroing.
    pub fn join_with_private_slices(
        base: &Self,
        dynamic: &mut [Self],
        transient_slices: &[PhysicalSlice],
    ) -> Self {
        let mut out = if dynamic.is_empty() {
            base.clone()
        } else if base.is_empty() && dynamic.len() == 1 {
            std::mem::take(&mut dynamic[0])
        } else {
            let mut total_groups = base.groups().len();
            let mut total_len = base.len();
            for item in dynamic.iter() {
                if !item.is_empty() {
                    debug_assert!(item.private_slabs[0].is_none());
                    total_groups += item.groups().len();
                    total_len += item.len();
                }
            }
            if total_groups == 0 {
                Self::default()
            } else if total_groups <= 4 {
                let mut small: [Option<Arc<Group>>; 4] = Default::default();
                let mut idx = 0usize;
                for g in base.groups() {
                    small[idx] = Some(g.clone());
                    idx += 1;
                }
                for item in dynamic.iter_mut() {
                    if !item.is_empty() {
                        Self::push_owned_small(std::mem::take(item), &mut small, &mut idx);
                    }
                }
                match idx {
                    0 => Self::default(),
                    1 => Self::from_groups(Inputs::One(small[0].take().unwrap())),
                    2 => Self::from_groups(Inputs::Two(
                        [small[0].take().unwrap(), small[1].take().unwrap()],
                        total_len,
                    )),
                    3 => Self::from_groups(Inputs::Three(
                        [
                            small[0].take().unwrap(),
                            small[1].take().unwrap(),
                            small[2].take().unwrap(),
                        ],
                        total_len,
                    )),
                    4 => Self::from_groups(Inputs::Four(
                        [
                            small[0].take().unwrap(),
                            small[1].take().unwrap(),
                            small[2].take().unwrap(),
                            small[3].take().unwrap(),
                        ],
                        total_len,
                    )),
                    _ => unreachable!(),
                }
            } else {
                let mut uninit = Arc::<[Arc<Group>]>::new_uninit_slice(total_groups);
                let dst = Arc::get_mut(&mut uninit).unwrap();
                let mut pos = 0usize;
                for g in base.groups() {
                    dst[pos].write(g.clone());
                    pos += 1;
                }
                for item in dynamic.iter_mut() {
                    if !item.is_empty() {
                        Self::write_owned_groups(std::mem::take(item), dst, &mut pos);
                    }
                }
                debug_assert_eq!(pos, total_groups);
                let joined = unsafe { uninit.assume_init() };
                Self::from_groups(Inputs::Joined(joined, total_len))
            }
        };
        if transient_slices.is_empty() {
            return out;
        }
        'outer: for slice in transient_slices {
            let pure = !slice.writable
                && slice.is_private_data()
                && matches!(slice.origin, super::Origin::Anonymous);
            if !pure {
                let tail: Self = transient_slices
                    .iter()
                    .cloned()
                    .map(|range| PhysicalUse {
                        range,
                        write: false,
                        read_role: super::PhysicalReadRole::Private,
                    })
                    .collect();
                out.private_slabs = Default::default();
                return Self::append(&out, tail);
            }
            let buf = &slice.span.buffer;
            for slot in &mut out.private_slabs {
                match slot {
                    Some(existing) if Arc::ptr_eq(existing, buf) => continue 'outer,
                    Some(_) => {}
                    None => {
                        *slot = Some(buf.clone());
                        continue 'outer;
                    }
                }
            }
            let tail: Self = transient_slices
                .iter()
                .cloned()
                .map(|range| PhysicalUse {
                    range,
                    write: false,
                    read_role: super::PhysicalReadRole::Private,
                })
                .collect();
            out.private_slabs = Default::default();
            return Self::append(&out, tail);
        }
        out
    }

    /// Append `tail` to `base` without heap allocation for <= 4 groups.
    pub fn append(base: &Self, tail: Self) -> Self {
        if tail.is_empty() {
            return base.clone();
        }
        if base.is_empty() {
            return tail;
        }
        debug_assert!(base.private_slabs[0].is_none() && tail.private_slabs[0].is_none());
        let base_groups = base.groups();
        let total_groups = base_groups.len() + tail.groups().len();
        let total_len = base.len() + tail.len();
        if total_groups <= 4 {
            let mut small: [Option<Arc<Group>>; 4] = Default::default();
            let mut idx = 0usize;
            for g in base_groups {
                small[idx] = Some(g.clone());
                idx += 1;
            }
            Self::push_owned_small(tail, &mut small, &mut idx);
            return match idx {
                2 => Self::from_groups(Inputs::Two(
                    [small[0].take().unwrap(), small[1].take().unwrap()],
                    total_len,
                )),
                3 => Self::from_groups(Inputs::Three(
                    [
                        small[0].take().unwrap(),
                        small[1].take().unwrap(),
                        small[2].take().unwrap(),
                    ],
                    total_len,
                )),
                4 => Self::from_groups(Inputs::Four(
                    [
                        small[0].take().unwrap(),
                        small[1].take().unwrap(),
                        small[2].take().unwrap(),
                        small[3].take().unwrap(),
                    ],
                    total_len,
                )),
                _ => unreachable!(),
            };
        }
        let mut uninit = Arc::<[Arc<Group>]>::new_uninit_slice(total_groups);
        let dst = Arc::get_mut(&mut uninit).unwrap();
        let mut pos = 0usize;
        for g in base_groups {
            dst[pos].write(g.clone());
            pos += 1;
        }
        Self::write_owned_groups(tail, dst, &mut pos);
        debug_assert_eq!(pos, total_groups);
        let joined = unsafe { uninit.assume_init() };
        Self::from_groups(Inputs::Joined(joined, total_len))
    }

    /// Retain each original group in operand order. No row, mapping, upload
    /// owner or canonical effect is rebuilt when another stage is appended.
    pub fn join(inputs: impl IntoIterator<Item = Self>) -> Self {
        let mut small: [Option<Arc<Group>>; 4] = Default::default();
        let mut small_len = 0usize;
        let mut vec_groups: Option<Vec<Arc<Group>>> = None;
        let mut total_len = 0usize;
        for input in inputs {
            if input.is_empty() {
                continue;
            }
            debug_assert!(input.private_slabs[0].is_none());
            total_len += input.len();
            if let Some(groups) = &mut vec_groups {
                Self::push_owned_groups(input, groups);
            } else if small_len + input.groups().len() <= 4 {
                Self::push_owned_small(input, &mut small, &mut small_len);
            } else {
                let mut groups = Vec::with_capacity((small_len + input.groups().len()).max(8));
                for slot in &mut small[..small_len] {
                    groups.push(slot.take().unwrap());
                }
                small_len = 0;
                Self::push_owned_groups(input, &mut groups);
                vec_groups = Some(groups);
            }
        }
        if let Some(groups) = vec_groups {
            return Self::from_groups(Inputs::Joined(Arc::from(groups), total_len));
        }
        match small_len {
            0 => Self::default(),
            1 => Self::from_groups(Inputs::One(small[0].take().unwrap())),
            2 => Self::from_groups(Inputs::Two(
                [small[0].take().unwrap(), small[1].take().unwrap()],
                total_len,
            )),
            3 => Self::from_groups(Inputs::Three(
                [
                    small[0].take().unwrap(),
                    small[1].take().unwrap(),
                    small[2].take().unwrap(),
                ],
                total_len,
            )),
            4 => Self::from_groups(Inputs::Four(
                [
                    small[0].take().unwrap(),
                    small[1].take().unwrap(),
                    small[2].take().unwrap(),
                    small[3].take().unwrap(),
                ],
                total_len,
            )),
            _ => unreachable!(),
        }
    }

    pub fn len(&self) -> usize {
        match &self.groups {
            Inputs::Empty => 0,
            Inputs::One(group) => group.rows.len(),
            Inputs::Two(_, len) | Inputs::Three(_, len) | Inputs::Four(_, len) => *len,
            Inputs::Joined(_, len) => *len,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0 && self.private_slabs[0].is_none()
    }

    pub fn last(&self) -> Option<&PhysicalUse> {
        self.groups().last()?.rows.last()
    }

    pub fn iter(&self) -> impl Iterator<Item = &PhysicalUse> + Clone {
        self.groups().iter().flat_map(|group| group.rows.iter())
    }

    pub(crate) fn groups(&self) -> &[Arc<Group>] {
        match &self.groups {
            Inputs::Empty => &[],
            Inputs::One(group) => std::slice::from_ref(group),
            Inputs::Two(groups, _) => groups,
            Inputs::Three(groups, _) => groups,
            Inputs::Four(groups, _) => groups,
            Inputs::Joined(groups, _) => groups,
        }
    }

    /// Charge the owned rows and a bound on their lazy admission metadata.
    /// Compositions share their child groups rather than duplicating rows.
    pub(crate) fn metadata_bytes(&self) -> usize {
        let joined = match &self.groups {
            Inputs::Joined(groups, _) => {
                2 * std::mem::size_of::<usize>() + std::mem::size_of_val(groups.as_ref())
            }
            _ => 0,
        };
        joined
            + self
                .groups()
                .iter()
                .map(|group| {
                    std::mem::size_of::<Group>()
                        + 2 * std::mem::size_of::<usize>()
                        + match &group.rows {
                            GroupRows::One(_) => 0,
                            GroupRows::Many(rows) => std::mem::size_of_val(rows.as_ref()),
                        }
                        + if group.plan.is_none() {
                            0
                        } else {
                            Plan::reserved_bytes(group.rows.as_slice())
                        }
                })
                .sum::<usize>()
    }
}
