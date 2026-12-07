//! Original immutable input groups retain their geometry and admission recipe.
//! Composition borrows those groups instead of rebuilding each physical row.
use super::{PhysicalReadRole, PhysicalSlice, PhysicalUse};
use crate::{commands::LogicalUse, footprint::Footprint};
use std::{
    mem::MaybeUninit,
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

mod plan;
use plan::Plan;

struct PrivateSlabs {
    buf: [MaybeUninit<Arc<crate::allocation::Buffer>>; 3],
    len: u8,
}

impl Default for PrivateSlabs {
    #[inline]
    fn default() -> Self {
        Self {
            buf: [const { MaybeUninit::uninit() }; 3],
            len: 0,
        }
    }
}

impl PrivateSlabs {
    #[inline]
    fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    fn as_slice(&self) -> &[Arc<crate::allocation::Buffer>] {
        if self.len == 0 {
            return &[];
        }
        unsafe {
            std::slice::from_raw_parts(
                self.buf.as_ptr().cast::<Arc<crate::allocation::Buffer>>(),
                usize::from(self.len),
            )
        }
    }

    #[inline]
    fn clear(&mut self) {
        let len = usize::from(self.len);
        self.len = 0;
        for slot in &mut self.buf[..len] {
            unsafe { slot.assume_init_drop() };
        }
    }

    #[inline]
    fn push_unique(&mut self, buf: &Arc<crate::allocation::Buffer>) -> bool {
        for existing in self.as_slice() {
            if Arc::ptr_eq(existing, buf) {
                return true;
            }
        }
        let idx = usize::from(self.len);
        if idx == 3 {
            return false;
        }
        self.buf[idx].write(buf.clone());
        self.len = (idx + 1) as u8;
        true
    }
}

impl Clone for PrivateSlabs {
    #[inline]
    fn clone(&self) -> Self {
        let mut out = Self::default();
        if self.len != 0 {
            for (dst, src) in out.buf.iter_mut().zip(self.as_slice()) {
                dst.write(src.clone());
            }
            out.len = self.len;
        }
        out
    }
}

impl Drop for PrivateSlabs {
    #[inline]
    fn drop(&mut self) {
        if self.len != 0 {
            self.clear();
        }
    }
}

#[derive(Clone, Default)]
pub struct PhysicalInputs {
    groups: Inputs,
    private_slabs: PrivateSlabs,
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

    pub fn with_private_slice(&self, stage: usize, slice: PhysicalSlice) -> Self {
        let mut out = self.clone();
        out.0[stage] = PhysicalInputs::join_with_private_slices(&out.0[stage], &mut [], &[slice]);
        out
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

const INLINE_GROUPS: usize = 16;

struct InlineGroups {
    buf: [MaybeUninit<Arc<Group>>; INLINE_GROUPS],
    len: u8,
    rows: u32,
}

impl InlineGroups {
    #[inline]
    fn empty(rows: u32) -> Self {
        Self {
            buf: [const { MaybeUninit::uninit() }; INLINE_GROUPS],
            len: 0,
            rows,
        }
    }

    #[inline]
    fn push(&mut self, group: Arc<Group>) {
        let idx = usize::from(self.len);
        debug_assert!(idx < INLINE_GROUPS);
        self.buf[idx].write(group);
        self.len = (idx + 1) as u8;
    }

    #[inline]
    fn as_slice(&self) -> &[Arc<Group>] {
        unsafe {
            std::slice::from_raw_parts(
                self.buf.as_ptr().cast::<Arc<Group>>(),
                usize::from(self.len),
            )
        }
    }
}

impl Clone for InlineGroups {
    fn clone(&self) -> Self {
        let mut out = Self::empty(self.rows);
        for g in self.as_slice() {
            out.push(g.clone());
        }
        out
    }
}

impl Drop for InlineGroups {
    fn drop(&mut self) {
        let len = usize::from(self.len);
        for slot in &mut self.buf[..len] {
            unsafe { slot.assume_init_drop() };
        }
    }
}

#[derive(Clone, Default)]
enum Inputs {
    #[default]
    Empty,
    One(Arc<Group>),
    Inline(InlineGroups),
    Joined(Arc<[Arc<Group>]>, usize),
    Split {
        base: Arc<[Arc<Group>]>,
        tail: InlineGroups,
    },
}

pub(crate) enum GroupRows {
    One(PhysicalUse),
    Two([PhysicalUse; 2]),
    Many(Box<[PhysicalUse]>),
}

impl GroupRows {
    #[inline]
    pub(crate) fn as_slice(&self) -> &[PhysicalUse] {
        match self {
            Self::One(row) => std::slice::from_ref(row),
            Self::Two(rows) => rows.as_slice(),
            Self::Many(rows) => rows,
        }
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::One(_) => 1,
            Self::Two(_) => 2,
            Self::Many(rows) => rows.len(),
        }
    }

    #[inline]
    pub(crate) fn last(&self) -> Option<&PhysicalUse> {
        match self {
            Self::One(row) => Some(row),
            Self::Two(rows) => Some(&rows[1]),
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

const FLAG_PURE_PRIVATE: u16 = 1 << 0;
const FLAG_HAS_GUEST_ACCESS: u16 = 1 << 1;
const FLAG_HAS_GUEST_WRITES: u16 = 1 << 2;
const FLAG_HAS_FAST_ADMIT: u16 = 1 << 3;
const FLAG_HAS_ENVELOPE: u16 = 1 << 4;
const FLAG_POOLS_COMPLETE: u16 = 1 << 5;
const FLAG_HAS_PLAN: u16 = 1 << 6;
const FLAG_SINGLE_ROW: u16 = 1 << 7;
const FLAG_HAS_NON_GUEST_EFFECT: u16 = 1 << 8;

pub(crate) struct AliasQuery<'a> {
    pub accepted_gen: u64,
    pub accepted_buckets: [u64; 4],
    pub pending_buckets: [u64; 4],
    pub accepted_pools: Option<&'a [u32]>,
    pub pending_pools: Option<&'a [u32]>,
    pub has_pending: bool,
}

/// Hot admission & alias metadata sit in the first two cache lines so hit-path
/// `admit_group` and clean `visit_alias_rows` never chase `Box<Plan>` or `rows`.
pub(crate) struct Group {
    flags: u16,
    guest_pools_len: u8,
    scope: Effects,
    ctx_ptr: usize,
    clean_image_gen: AtomicU64,
    guest_min: u64,
    guest_max: u64,
    guest_buckets: [u64; 4],
    guest_pools: [u64; 4],
    plan: Option<Box<Plan>>,
    pub rows: GroupRows,
    guest_chunks: smallvec::SmallVec<[(u64, u64); 4]>,
}

/// 2 MiB chunk granularity (`1 << 21`), packed 64 chunks (128 MiB) per `u64` segment.
/// Exact match with host `ImageChunkMap` (`seg = addr >> 27`, bit `(addr >> 21) & 63`).
const GUEST_CHUNK_SHIFT: u32 = 21;
const GUEST_SEG_BITS: u32 = 6;

#[inline]
pub(crate) fn visit_range_guest_chunks(
    start: u64,
    end: u64,
    mut accept: impl FnMut(u64, u64) -> bool,
) -> bool {
    if start >= end {
        return true;
    }
    let first_chunk = start >> GUEST_CHUNK_SHIFT;
    let last_chunk = (end - 1) >> GUEST_CHUNK_SHIFT;
    let first_seg = first_chunk >> GUEST_SEG_BITS;
    let last_seg = last_chunk >> GUEST_SEG_BITS;
    let first_bit = (first_chunk & 63) as u32;
    let last_bit = (last_chunk & 63) as u32;
    if first_seg == last_seg {
        let count = last_bit - first_bit + 1;
        let mask = if count == 64 {
            u64::MAX
        } else {
            ((1u64 << count) - 1) << first_bit
        };
        return accept(first_seg, mask);
    }
    if !accept(first_seg, u64::MAX << first_bit) {
        return false;
    }
    for seg in (first_seg + 1)..last_seg {
        if !accept(seg, u64::MAX) {
            return false;
        }
    }
    let last_mask = if last_bit == 63 {
        u64::MAX
    } else {
        (1u64 << (last_bit + 1)) - 1
    };
    accept(last_seg, last_mask)
}

#[inline]
fn or_chunk_seg(segs: &mut smallvec::SmallVec<[(u64, u64); 4]>, seg: u64, bits: u64) {
    if bits == 0 {
        return;
    }
    if let Some(last) = segs.last_mut() {
        if last.0 == seg {
            last.1 |= bits;
            return;
        }
        if last.0 < seg {
            segs.push((seg, bits));
            return;
        }
    } else {
        segs.push((seg, bits));
        return;
    }
    match segs.binary_search_by_key(&seg, |&(s, _)| s) {
        Ok(idx) => segs[idx].1 |= bits,
        Err(idx) => segs.insert(idx, (seg, bits)),
    }
}

fn spans_guest_chunks(spans: &[Range<u64>]) -> smallvec::SmallVec<[(u64, u64); 4]> {
    let mut segs = smallvec::SmallVec::new();
    for span in spans {
        visit_range_guest_chunks(span.start, span.end, |seg, bits| {
            or_chunk_seg(&mut segs, seg, bits);
            true
        });
    }
    segs
}

fn rows_guest_chunks(rows: &[PhysicalUse]) -> smallvec::SmallVec<[(u64, u64); 4]> {
    let mut segs = smallvec::SmallVec::new();
    for row in rows {
        if !plan::effect(row) || row.range.size() == 0 {
            continue;
        }
        if row.range.span.buffer.guest_origin.get().is_none() {
            continue;
        }
        let start = row.range.address();
        visit_range_guest_chunks(start, start + row.range.size(), |seg, bits| {
            or_chunk_seg(&mut segs, seg, bits);
            true
        });
    }
    segs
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
    #[inline]
    pub(crate) fn is_pure_private(&self) -> bool {
        (self.flags & FLAG_PURE_PRIVATE) != 0
    }

    #[inline]
    fn has_plan(&self) -> bool {
        (self.flags & FLAG_HAS_PLAN) != 0
    }

    #[inline]
    fn is_single_row(&self) -> bool {
        (self.flags & FLAG_SINGLE_ROW) != 0
    }

    #[inline]
    fn has_envelope(&self) -> bool {
        (self.flags & FLAG_HAS_ENVELOPE) != 0
    }

    #[inline]
    fn pools_complete(&self) -> bool {
        (self.flags & FLAG_POOLS_COMPLETE) != 0
    }

    /// A successful loan retains the effects from the original admission walk.
    /// Cache-hit path reads only hot cache line 0 without touching `Box<Plan>`.
    #[inline]
    pub fn admit(
        self: &Arc<Self>,
        recorder: &mut crate::Recorder<'_>,
    ) -> Result<Option<Effects>, crate::Error> {
        if (self.flags & FLAG_PURE_PRIVATE) != 0 {
            if self.ctx_ptr != Arc::as_ptr(recorder.ctx) as usize {
                return Err(crate::Error::WrongDevice);
            }
            return Ok(Some(Effects::default()));
        }
        if (self.flags & FLAG_HAS_FAST_ADMIT) == 0 {
            return Ok(None);
        }
        if !recorder.footprint.has_group(self) {
            self.admit_miss(recorder)?;
        }
        Ok(Some(self.scope))
    }

    #[cold]
    #[inline(never)]
    fn admit_miss(
        self: &Arc<Self>,
        recorder: &mut crate::Recorder<'_>,
    ) -> Result<(), crate::Error> {
        if let GroupRows::One(row) = &self.rows {
            recorder.admit_physical(&row.range, true, row.write, false)?;
            self.remember(recorder);
            return Ok(());
        }
        let plan = self.plan.as_deref().expect("fast-admit plan");
        plan.admit(recorder)?;
        self.remember(recorder);
        if !plan.logical.is_empty() {
            if let Some(journal) = recorder.detached.as_deref_mut() {
                journal.uses.push(LogicalUse::Group(self.clone()));
            } else {
                self.apply_logical(recorder.footprint);
            }
        }
        Ok(())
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
        let (effects, rows): (&[plan::Effect], &[PhysicalUse]) = if self.is_pure_private() {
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
        if self.is_pure_private() {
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
        self.has_guest_writes()
            .then(|| self.effect_rows())
            .into_iter()
            .flatten()
            .filter_map(|(span, write)| {
                (write && span.buffer.guest_origin.get().is_some()).then_some(span)
            })
    }

    #[inline]
    pub(crate) fn has_guest_access(&self) -> bool {
        (self.flags & FLAG_HAS_GUEST_ACCESS) != 0
    }

    #[inline]
    pub(crate) fn has_non_guest_effect(&self) -> bool {
        (self.flags & FLAG_HAS_NON_GUEST_EFFECT) != 0
    }

    #[inline]
    pub(crate) fn guest_envelope(&self) -> Option<Range<u64>> {
        self.has_envelope()
            .then_some(self.guest_min..self.guest_max)
    }

    #[inline]
    pub(crate) fn guest_buckets(&self) -> [u64; 4] {
        self.guest_buckets
    }

    #[inline]
    pub(crate) fn guest_chunks(&self) -> &[(u64, u64)] {
        &self.guest_chunks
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
        self.pools_complete()
            .then_some(&self.guest_pools[..usize::from(self.guest_pools_len)])
    }

    #[inline]
    pub(crate) fn has_guest_writes(&self) -> bool {
        (self.flags & FLAG_HAS_GUEST_WRITES) != 0
    }

    #[inline]
    fn pools_clean(&self, pool_counts: Option<&[u32]>) -> bool {
        let Some(counts) = pool_counts else {
            return false;
        };
        if !self.pools_complete() {
            return false;
        }
        let len = usize::from(self.guest_pools_len);
        for &serial in &self.guest_pools[..len] {
            if counts.get(serial as usize).copied().unwrap_or(0) != 0 {
                return false;
            }
        }
        true
    }

    /// An envelope can prove there is no representation bridge, never that
    /// bytes are covered or that a guest pool is still registered.
    /// Returns `true` if any span may bridge with `accepted` images.
    #[inline]
    pub(crate) fn visit_alias_rows(
        &self,
        query: &AliasQuery<'_>,
        accepted_may_bridge: &mut impl FnMut(Range<u64>) -> bool,
        pending_may_bridge: &mut impl FnMut(Range<u64>) -> bool,
        visit: &mut impl FnMut(&crate::allocation::Span, bool, bool),
    ) -> bool {
        if !self.has_guest_access() {
            return false;
        }
        let has_known_layout = self.has_plan() || self.is_single_row();
        if !has_known_layout {
            return self.visit_alias_rows_rejected(visit);
        }
        let read_only = !self.has_guest_writes();
        let accepted_clean = query.accepted_gen == 0
            || self.clean_image_gen.load(Ordering::Relaxed) == query.accepted_gen
            || self.pools_clean(query.accepted_pools)
            || (!buckets_intersect(self.guest_buckets, query.accepted_buckets) && {
                self.clean_image_gen
                    .store(query.accepted_gen, Ordering::Relaxed);
                true
            });
        let pending_clean = !query.has_pending
            || !buckets_intersect(self.guest_buckets, query.pending_buckets)
            || self.pools_clean(query.pending_pools);
        if read_only && accepted_clean && pending_clean {
            return false;
        }
        self.visit_alias_rows_slow(
            query,
            accepted_clean,
            pending_clean,
            accepted_may_bridge,
            pending_may_bridge,
            visit,
        )
    }

    #[cold]
    #[inline(never)]
    fn visit_alias_rows_rejected(
        &self,
        visit: &mut impl FnMut(&crate::allocation::Span, bool, bool),
    ) -> bool {
        // Diagnostic and rejected multi-row plans keep the exact visit.
        for row in self.rows.as_slice() {
            if plan::effect(row) {
                visit(&row.range.span, row.write, true);
            }
        }
        true
    }

    #[cold]
    #[inline(never)]
    fn visit_alias_rows_slow(
        &self,
        query: &AliasQuery<'_>,
        mut accepted_clean: bool,
        pending_clean: bool,
        accepted_may_bridge: &mut impl FnMut(Range<u64>) -> bool,
        pending_may_bridge: &mut impl FnMut(Range<u64>) -> bool,
        visit: &mut impl FnMut(&crate::allocation::Span, bool, bool),
    ) -> bool {
        let read_only = !self.has_guest_writes();
        if let Some(plan) = self.plan.as_deref() {
            let spans = plan.guest_spans.as_ref();
            if spans.is_empty() {
                return false;
            }
            if accepted_clean && pending_clean {
                for effect in &plan.effects {
                    if effect.guest_span != u32::MAX && effect.write {
                        visit(&effect.span, true, false);
                    }
                }
                return false;
            }
            if spans.len() == 1 {
                let span = &spans[0];
                let accepted_hit = !accepted_clean && accepted_may_bridge(span.clone());
                if !accepted_clean && !accepted_hit && query.accepted_gen != 0 {
                    self.clean_image_gen
                        .store(query.accepted_gen, Ordering::Relaxed);
                }
                let bridge = accepted_hit || (!pending_clean && pending_may_bridge(span.clone()));
                if !bridge && read_only {
                    return accepted_hit;
                }
                for effect in &plan.effects {
                    if effect.guest_span != u32::MAX && (bridge || effect.write) {
                        visit(&effect.span, effect.write, bridge);
                    }
                }
                return accepted_hit;
            }
            if self.has_envelope()
                && !accepted_clean
                && !accepted_may_bridge(self.guest_min..self.guest_max)
            {
                if query.accepted_gen != 0 {
                    self.clean_image_gen
                        .store(query.accepted_gen, Ordering::Relaxed);
                }
                accepted_clean = true;
            }
            let mut pending_active = !pending_clean;
            if pending_active
                && self.has_envelope()
                && !pending_may_bridge(self.guest_min..self.guest_max)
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
                return false;
            }
            let mut any_accepted_hit = false;
            let mut any_bridge = false;
            let mut mask = 0u64;
            let mut overflow = Vec::new();
            if spans.len() <= 64 {
                for (i, span) in spans.iter().enumerate() {
                    let span_buckets = range_buckets(span.start, span.end);
                    let acc_hit = !accepted_clean
                        && buckets_intersect(span_buckets, query.accepted_buckets)
                        && accepted_may_bridge(span.clone());
                    any_accepted_hit |= acc_hit;
                    let hit = acc_hit
                        || (pending_active
                            && buckets_intersect(span_buckets, query.pending_buckets)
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
                        && buckets_intersect(span_buckets, query.accepted_buckets)
                        && accepted_may_bridge(span.clone());
                    any_accepted_hit |= acc_hit;
                    let hit = acc_hit
                        || (pending_active
                            && buckets_intersect(span_buckets, query.pending_buckets)
                            && pending_may_bridge(span.clone()));
                    if hit {
                        overflow[i] = true;
                        any_bridge = true;
                    }
                }
            }
            if !accepted_clean && !any_accepted_hit && query.accepted_gen != 0 {
                self.clean_image_gen
                    .store(query.accepted_gen, Ordering::Relaxed);
            }
            if !any_bridge && read_only {
                return any_accepted_hit;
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
            any_accepted_hit
        } else if let GroupRows::One(row) = &self.rows {
            let write = !read_only;
            let span = self.guest_min..self.guest_max;
            let accepted_hit = !accepted_clean && accepted_may_bridge(span.clone());
            if !accepted_clean && !accepted_hit && query.accepted_gen != 0 {
                self.clean_image_gen
                    .store(query.accepted_gen, Ordering::Relaxed);
            }
            let bridge = accepted_hit || (!pending_clean && pending_may_bridge(span));
            if bridge || write {
                visit(&row.range.span, write, bridge);
            }
            accepted_hit
        } else {
            false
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
        let group_rows = if rows.len() == 2 {
            let mut it = rows.into_iter();
            GroupRows::Two([it.next().unwrap(), it.next().unwrap()])
        } else {
            GroupRows::Many(rows.into_boxed_slice())
        };
        let rows_slice = group_rows.as_slice();
        let first_ctx = &rows_slice[0].range.span.buffer.ctx;
        let ctx_ptr = Arc::as_ptr(first_ctx) as usize;
        if rows_slice
            .iter()
            .all(|row| is_pure_private(row) && Arc::ptr_eq(&row.range.span.buffer.ctx, first_ctx))
        {
            return Self::from_groups(Inputs::One(Arc::new(Group {
                flags: FLAG_PURE_PRIVATE | FLAG_HAS_FAST_ADMIT | FLAG_POOLS_COMPLETE,
                guest_pools_len: 0,
                scope: Effects::default(),
                ctx_ptr,
                clean_image_gen: AtomicU64::new(0),
                guest_min: 0,
                guest_max: 0,
                guest_buckets: [0; 4],
                guest_pools: [0; 4],
                plan: None,
                rows: group_rows,
                guest_chunks: smallvec::SmallVec::new(),
            })));
        }
        let plan = Plan::new(rows_slice).map(Box::new);
        let (
            guest_envelope,
            guest_buckets,
            guest_chunks,
            has_guest_access,
            has_guest_writes,
            has_non_guest_effect,
            scope,
        ) = match &plan {
            Some(plan) => (
                spans_envelope(&plan.guest_spans),
                spans_buckets(&plan.guest_spans),
                spans_guest_chunks(&plan.guest_spans),
                !plan.guest_spans.is_empty(),
                plan.guest_writes,
                plan.effects.iter().any(|e| e.guest_span == u32::MAX),
                plan.scope,
            ),
            None => {
                let has = rows_slice.iter().any(|row| {
                    plan::effect(row) && row.range.span.buffer.guest_origin.get().is_some()
                });
                let has_non_guest = rows_slice.iter().any(|row| {
                    plan::effect(row) && row.range.span.buffer.guest_origin.get().is_none()
                });
                let chunks = if has {
                    rows_guest_chunks(rows_slice)
                } else {
                    smallvec::SmallVec::new()
                };
                (
                    None,
                    [u64::MAX; 4],
                    chunks,
                    has,
                    has,
                    has_non_guest,
                    Effects::default(),
                )
            }
        };
        let (guest_pools, guest_pools_len, guest_pools_complete) = if has_guest_access {
            collect_guest_pools(rows_slice)
        } else {
            ([0; 4], 0, true)
        };
        let mut flags = 0u16;
        if has_guest_access {
            flags |= FLAG_HAS_GUEST_ACCESS;
        }
        if has_guest_writes {
            flags |= FLAG_HAS_GUEST_WRITES;
        }
        if has_non_guest_effect {
            flags |= FLAG_HAS_NON_GUEST_EFFECT;
        }
        if plan.is_some() {
            flags |= FLAG_HAS_PLAN | FLAG_HAS_FAST_ADMIT;
        }
        if guest_pools_complete {
            flags |= FLAG_POOLS_COMPLETE;
        }
        let (guest_min, guest_max) = match guest_envelope {
            Some(env) => {
                flags |= FLAG_HAS_ENVELOPE;
                (env.start, env.end)
            }
            None => (0, 0),
        };
        Self::from_groups(Inputs::One(Arc::new(Group {
            flags,
            guest_pools_len,
            scope,
            ctx_ptr,
            clean_image_gen: AtomicU64::new(0),
            guest_min,
            guest_max,
            guest_buckets,
            guest_pools,
            plan,
            rows: group_rows,
            guest_chunks,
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
            private_slabs: PrivateSlabs::default(),
        }
    }

    #[inline]
    pub(crate) fn private_slabs(&self) -> &[Arc<crate::allocation::Buffer>] {
        self.private_slabs.as_slice()
    }

    /// Attach transient pure-private ReBAR slices inline without heap allocation.
    pub fn with_private_slices(base: &Self, slices: &[PhysicalSlice]) -> Self {
        let mut out = base.clone();
        for slice in slices {
            let pure = !slice.writable
                && slice.is_private_data()
                && matches!(slice.origin, super::Origin::Anonymous);
            if !pure || !out.private_slabs.push_unique(&slice.span.buffer) {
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
        let guest_buckets = guest_span
            .as_ref()
            .map_or([0; 4], |(span, _)| range_buckets(span.start, span.end));
        let guest_chunks = match &guest_span {
            Some((span, _)) => spans_guest_chunks(std::slice::from_ref(span)),
            None => smallvec::SmallVec::new(),
        };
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
        let ctx_ptr = Arc::as_ptr(&row.range.span.buffer.ctx) as usize;
        let scope = if pure_private {
            Effects::default()
        } else {
            Effects::of(&row)
        };
        let mut flags = FLAG_HAS_FAST_ADMIT | FLAG_SINGLE_ROW;
        if pure_private {
            flags |= FLAG_PURE_PRIVATE;
        } else if plan::effect(&row) && !has_guest_access {
            flags |= FLAG_HAS_NON_GUEST_EFFECT;
        }
        if guest_pools_complete {
            flags |= FLAG_POOLS_COMPLETE;
        }
        let (guest_min, guest_max) = match guest_span {
            Some((span, write)) => {
                flags |= FLAG_HAS_GUEST_ACCESS | FLAG_HAS_ENVELOPE;
                if write {
                    flags |= FLAG_HAS_GUEST_WRITES;
                }
                (span.start, span.end)
            }
            None => (0, 0),
        };
        Self::from_groups(Inputs::One(Arc::new(Group {
            flags,
            guest_pools_len,
            scope,
            ctx_ptr,
            clean_image_gen: AtomicU64::new(0),
            guest_min,
            guest_max,
            guest_buckets,
            guest_pools,
            plan: None,
            rows: GroupRows::One(row),
            guest_chunks,
        })))
    }

    /// Construct read-only sub-slice uses of ONE `PhysicalSlice`. Adjacent or
    /// overlapping sorted reads coalesce before cloning `slice`, avoiding
    /// intermediate `Vec` / `Box<Plan>` / `PhysicalSlice` churn.
    pub fn from_single_slice_reads(
        slice: &PhysicalSlice,
        fixed_reads: &[Range<u32>],
        read_role: PhysicalReadRole,
    ) -> Result<Self, crate::Error> {
        let slice_size = slice.size();
        let mut ranges: smallvec::SmallVec<[Range<u64>; 8]> = smallvec::SmallVec::new();
        for r in fixed_reads {
            let start = u64::from(r.start);
            let end = u64::from(r.end).min(slice_size);
            if start >= end {
                continue;
            }
            if let Some(last) = ranges.last_mut() {
                if start > last.end {
                    ranges.push(start..end);
                    continue;
                }
                if start >= last.start {
                    if end > last.end {
                        last.end = end;
                    }
                    continue;
                }
            } else {
                ranges.push(start..end);
                continue;
            }
            // Out-of-order range: keep `ranges` sorted & merged inline without sorting later.
            let mut idx = ranges.len();
            while idx > 0 && ranges[idx - 1].end >= start {
                idx -= 1;
            }
            if idx < ranges.len() && ranges[idx].start <= end {
                let merged_start = ranges[idx].start.min(start);
                let mut merged_end = ranges[idx].end.max(end);
                let mut merge_end = idx + 1;
                while merge_end < ranges.len() && ranges[merge_end].start <= merged_end {
                    merged_end = merged_end.max(ranges[merge_end].end);
                    merge_end += 1;
                }
                ranges[idx] = merged_start..merged_end;
                if merge_end > idx + 1 {
                    ranges.drain(idx + 1..merge_end);
                }
            } else {
                ranges.insert(idx, start..end);
            }
        }
        if ranges.is_empty() {
            return Ok(Self::default());
        }
        if ranges.len() == 1 {
            let r = &ranges[0];
            let range = if r.start == 0 && r.end == slice_size {
                slice.clone()
            } else {
                slice.slice(r.start, r.end - r.start)?
            };
            return Ok(Self::single(PhysicalUse {
                range,
                write: false,
                read_role,
            }));
        }
        let make_use = |r: &Range<u64>| -> Result<PhysicalUse, crate::Error> {
            let range = if r.start == 0 && r.end == slice_size {
                slice.clone()
            } else {
                slice.slice(r.start, r.end - r.start)?
            };
            Ok(PhysicalUse {
                range,
                write: false,
                read_role,
            })
        };
        let group_rows = if ranges.len() == 2 {
            GroupRows::Two([make_use(&ranges[0])?, make_use(&ranges[1])?])
        } else {
            let mut rows = Vec::with_capacity(ranges.len());
            for r in &ranges {
                rows.push(make_use(r)?);
            }
            GroupRows::Many(rows.into_boxed_slice())
        };
        let rows_slice = group_rows.as_slice();
        let ctx_ptr = Arc::as_ptr(&slice.span.buffer.ctx) as usize;
        if is_pure_private(&rows_slice[0]) {
            return Ok(Self::from_groups(Inputs::One(Arc::new(Group {
                flags: FLAG_PURE_PRIVATE | FLAG_HAS_FAST_ADMIT | FLAG_POOLS_COMPLETE,
                guest_pools_len: 0,
                scope: Effects::default(),
                ctx_ptr,
                clean_image_gen: AtomicU64::new(0),
                guest_min: 0,
                guest_max: 0,
                guest_buckets: [0; 4],
                guest_pools: [0; 4],
                plan: None,
                rows: group_rows,
                guest_chunks: smallvec::SmallVec::new(),
            }))));
        }
        let plan = Plan::from_single_slice_reads(slice, rows_slice).map(Box::new);
        let (
            guest_envelope,
            guest_buckets,
            guest_chunks,
            has_guest_access,
            has_non_guest_effect,
            scope,
        ) = match &plan {
            Some(plan) => (
                spans_envelope(&plan.guest_spans),
                spans_buckets(&plan.guest_spans),
                spans_guest_chunks(&plan.guest_spans),
                !plan.guest_spans.is_empty(),
                plan.effects.iter().any(|e| e.guest_span == u32::MAX),
                plan.scope,
            ),
            None => {
                let has = rows_slice.iter().any(|row| {
                    plan::effect(row) && row.range.span.buffer.guest_origin.get().is_some()
                });
                let has_non_guest = rows_slice.iter().any(|row| {
                    plan::effect(row) && row.range.span.buffer.guest_origin.get().is_none()
                });
                let chunks = if has {
                    rows_guest_chunks(rows_slice)
                } else {
                    smallvec::SmallVec::new()
                };
                (
                    None,
                    [u64::MAX; 4],
                    chunks,
                    has,
                    has_non_guest,
                    Effects::default(),
                )
            }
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
        let mut flags = 0u16;
        if has_guest_access {
            flags |= FLAG_HAS_GUEST_ACCESS;
        }
        if has_non_guest_effect {
            flags |= FLAG_HAS_NON_GUEST_EFFECT;
        }
        if plan.is_some() {
            flags |= FLAG_HAS_PLAN | FLAG_HAS_FAST_ADMIT;
        }
        if guest_pools_complete {
            flags |= FLAG_POOLS_COMPLETE;
        }
        let (guest_min, guest_max) = match guest_envelope {
            Some(env) => {
                flags |= FLAG_HAS_ENVELOPE;
                (env.start, env.end)
            }
            None => (0, 0),
        };
        Ok(Self::from_groups(Inputs::One(Arc::new(Group {
            flags,
            guest_pools_len,
            scope,
            ctx_ptr,
            clean_image_gen: AtomicU64::new(0),
            guest_min,
            guest_max,
            guest_buckets,
            guest_pools,
            plan,
            rows: group_rows,
            guest_chunks,
        }))))
    }

    #[inline]
    fn move_groups_into_uninit(
        groups: Inputs,
        dst: &mut [MaybeUninit<Arc<Group>>],
        pos: &mut usize,
    ) {
        match groups {
            Inputs::Empty => {}
            Inputs::One(g) => {
                dst[*pos].write(g);
                *pos += 1;
            }
            Inputs::Inline(mut inline) => {
                let len = usize::from(inline.len);
                inline.len = 0;
                for slot in &inline.buf[..len] {
                    dst[*pos].write(unsafe { slot.assume_init_read() });
                    *pos += 1;
                }
            }
            Inputs::Joined(groups, _) => {
                for g in groups.iter() {
                    dst[*pos].write(g.clone());
                    *pos += 1;
                }
            }
            Inputs::Split { base, mut tail } => {
                for g in base.iter() {
                    dst[*pos].write(g.clone());
                    *pos += 1;
                }
                let len = usize::from(tail.len);
                tail.len = 0;
                for slot in &tail.buf[..len] {
                    dst[*pos].write(unsafe { slot.assume_init_read() });
                    *pos += 1;
                }
            }
        }
    }

    #[inline]
    fn push_owned_groups(groups: Inputs, out: &mut Vec<Arc<Group>>) {
        match groups {
            Inputs::Empty => {}
            Inputs::One(g) => out.push(g),
            Inputs::Inline(mut inline) => {
                let len = usize::from(inline.len);
                inline.len = 0;
                for slot in &inline.buf[..len] {
                    out.push(unsafe { slot.assume_init_read() });
                }
            }
            Inputs::Joined(groups, _) => out.extend(groups.iter().cloned()),
            Inputs::Split { base, mut tail } => {
                out.extend(base.iter().cloned());
                let len = usize::from(tail.len);
                tail.len = 0;
                for slot in &tail.buf[..len] {
                    out.push(unsafe { slot.assume_init_read() });
                }
            }
        }
    }

    #[inline]
    fn move_groups_into_inline(groups: Inputs, out: &mut InlineGroups) {
        match groups {
            Inputs::Empty => {}
            Inputs::One(g) => out.push(g),
            Inputs::Inline(mut inline) => {
                let len = usize::from(inline.len);
                inline.len = 0;
                for slot in &inline.buf[..len] {
                    out.push(unsafe { slot.assume_init_read() });
                }
            }
            Inputs::Joined(groups, _) => {
                for g in groups.iter() {
                    out.push(g.clone());
                }
            }
            Inputs::Split { base, mut tail } => {
                for g in base.iter() {
                    out.push(g.clone());
                }
                let len = usize::from(tail.len);
                tail.len = 0;
                for slot in &tail.buf[..len] {
                    out.push(unsafe { slot.assume_init_read() });
                }
            }
        }
    }

    /// Join `base` (borrowed) with owned `dynamic` items and attach transient
    /// pure-private slices inline in one pass. When `base` is a shared
    /// `Inputs::Joined` template, borrows its `Arc<[Arc<Group>]>` with 1 atomic
    /// increment (`Inputs::Split`) instead of cloning every base `Arc<Group>`
    /// or allocating a per-draw `Arc<[Arc<Group>]>`.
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
            let mut dyn_groups = 0usize;
            let mut dyn_len = 0usize;
            for item in dynamic.iter() {
                if !item.is_empty() {
                    debug_assert!(item.private_slabs.is_empty());
                    dyn_groups += item.group_count();
                    dyn_len += item.len();
                }
            }
            let base_groups = base.group_count();
            let total_groups = base_groups + dyn_groups;
            let total_len = base.len() + dyn_len;
            if dyn_groups == 0 {
                base.clone()
            } else if total_groups == 0 {
                Self::default()
            } else if total_groups == 1 {
                let mut single = None;
                for item in dynamic.iter_mut() {
                    if !item.is_empty() {
                        single = Some(std::mem::replace(&mut item.groups, Inputs::Empty));
                        break;
                    }
                }
                Self::from_groups(single.unwrap_or(Inputs::Empty))
            } else if let Inputs::Joined(base_arc, _) = &base.groups
                && dyn_groups <= INLINE_GROUPS
                && total_len <= u32::MAX as usize
            {
                let mut tail = InlineGroups::empty(total_len as u32);
                for item in dynamic.iter_mut() {
                    if !item.is_empty() {
                        let taken = std::mem::replace(&mut item.groups, Inputs::Empty);
                        Self::move_groups_into_inline(taken, &mut tail);
                    }
                }
                debug_assert_eq!(usize::from(tail.len), dyn_groups);
                Self::from_groups(Inputs::Split {
                    base: base_arc.clone(),
                    tail,
                })
            } else if let Inputs::Split {
                base: base_arc,
                tail: base_tail,
            } = &base.groups
                && usize::from(base_tail.len) + dyn_groups <= INLINE_GROUPS
                && total_len <= u32::MAX as usize
            {
                let mut tail = InlineGroups::empty(total_len as u32);
                for g in base_tail.as_slice() {
                    tail.push(g.clone());
                }
                for item in dynamic.iter_mut() {
                    if !item.is_empty() {
                        let taken = std::mem::replace(&mut item.groups, Inputs::Empty);
                        Self::move_groups_into_inline(taken, &mut tail);
                    }
                }
                Self::from_groups(Inputs::Split {
                    base: base_arc.clone(),
                    tail,
                })
            } else if total_groups <= INLINE_GROUPS && total_len <= u32::MAX as usize {
                let mut inline = InlineGroups::empty(total_len as u32);
                let (a, b) = base.group_slices();
                for g in a.iter().chain(b) {
                    inline.push(g.clone());
                }
                for item in dynamic.iter_mut() {
                    if !item.is_empty() {
                        let taken = std::mem::replace(&mut item.groups, Inputs::Empty);
                        Self::move_groups_into_inline(taken, &mut inline);
                    }
                }
                debug_assert_eq!(usize::from(inline.len), total_groups);
                Self::from_groups(Inputs::Inline(inline))
            } else {
                let mut uninit = Arc::<[Arc<Group>]>::new_uninit_slice(total_groups);
                let dst = Arc::get_mut(&mut uninit).unwrap();
                let mut pos = 0usize;
                let (a, b) = base.group_slices();
                for g in a.iter().chain(b) {
                    dst[pos].write(g.clone());
                    pos += 1;
                }
                for item in dynamic.iter_mut() {
                    if !item.is_empty() {
                        let taken = std::mem::replace(&mut item.groups, Inputs::Empty);
                        Self::move_groups_into_uninit(taken, dst, &mut pos);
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
        for slice in transient_slices {
            let pure = !slice.writable
                && slice.is_private_data()
                && matches!(slice.origin, super::Origin::Anonymous);
            if !pure || !out.private_slabs.push_unique(&slice.span.buffer) {
                let tail: Self = transient_slices
                    .iter()
                    .cloned()
                    .map(|range| PhysicalUse {
                        range,
                        write: false,
                        read_role: super::PhysicalReadRole::Private,
                    })
                    .collect();
                out.private_slabs.clear();
                return Self::append(&out, tail);
            }
        }
        out
    }

    /// Append `tail` to `base` without heap allocation when `base` is shared
    /// (`Inputs::Split`) or `total_groups <= INLINE_GROUPS`.
    pub fn append(base: &Self, tail: Self) -> Self {
        if tail.is_empty() {
            return base.clone();
        }
        if base.is_empty() {
            return tail;
        }
        debug_assert!(base.private_slabs.is_empty() && tail.private_slabs.is_empty());
        let tail_groups = tail.group_count();
        let total_groups = base.group_count() + tail_groups;
        let total_len = base.len() + tail.len();
        if let Inputs::Joined(base_arc, _) = &base.groups
            && tail_groups <= INLINE_GROUPS
            && total_len <= u32::MAX as usize
        {
            let mut inline = InlineGroups::empty(total_len as u32);
            Self::move_groups_into_inline(tail.groups, &mut inline);
            return Self::from_groups(Inputs::Split {
                base: base_arc.clone(),
                tail: inline,
            });
        }
        if let Inputs::Split {
            base: base_arc,
            tail: base_tail,
        } = &base.groups
            && usize::from(base_tail.len) + tail_groups <= INLINE_GROUPS
            && total_len <= u32::MAX as usize
        {
            let mut inline = InlineGroups::empty(total_len as u32);
            for g in base_tail.as_slice() {
                inline.push(g.clone());
            }
            Self::move_groups_into_inline(tail.groups, &mut inline);
            return Self::from_groups(Inputs::Split {
                base: base_arc.clone(),
                tail: inline,
            });
        }
        if total_groups <= INLINE_GROUPS && total_len <= u32::MAX as usize {
            let mut inline = InlineGroups::empty(total_len as u32);
            let (a, b) = base.group_slices();
            for g in a.iter().chain(b) {
                inline.push(g.clone());
            }
            Self::move_groups_into_inline(tail.groups, &mut inline);
            debug_assert_eq!(usize::from(inline.len), total_groups);
            return Self::from_groups(Inputs::Inline(inline));
        }
        let mut uninit = Arc::<[Arc<Group>]>::new_uninit_slice(total_groups);
        let dst = Arc::get_mut(&mut uninit).unwrap();
        let mut pos = 0usize;
        let (a, b) = base.group_slices();
        for g in a.iter().chain(b) {
            dst[pos].write(g.clone());
            pos += 1;
        }
        Self::move_groups_into_uninit(tail.groups, dst, &mut pos);
        debug_assert_eq!(pos, total_groups);
        let joined = unsafe { uninit.assume_init() };
        Self::from_groups(Inputs::Joined(joined, total_len))
    }

    /// Retain each original group in operand order. Multi-group templates store
    /// a single shared `Arc<[Arc<Group>]>` so per-draw clones & `Split` joins
    /// pay 1 atomic refcount bump instead of cloning every member group.
    pub fn join(inputs: impl IntoIterator<Item = Self>) -> Self {
        let mut inline = InlineGroups::empty(0);
        let mut vec_groups: Option<Vec<Arc<Group>>> = None;
        let mut total_len = 0usize;
        for input in inputs {
            if input.is_empty() {
                continue;
            }
            debug_assert!(input.private_slabs.is_empty());
            total_len += input.len();
            if let Some(groups) = &mut vec_groups {
                Self::push_owned_groups(input.groups, groups);
            } else if usize::from(inline.len) + input.group_count() <= INLINE_GROUPS {
                Self::move_groups_into_inline(input.groups, &mut inline);
            } else {
                let mut groups = Vec::with_capacity(
                    (usize::from(inline.len) + input.group_count()).max(INLINE_GROUPS + 4),
                );
                let len = usize::from(inline.len);
                inline.len = 0;
                for slot in &inline.buf[..len] {
                    groups.push(unsafe { slot.assume_init_read() });
                }
                Self::push_owned_groups(input.groups, &mut groups);
                vec_groups = Some(groups);
            }
        }
        if let Some(groups) = vec_groups {
            return Self::from_groups(Inputs::Joined(Arc::from(groups), total_len));
        }
        match inline.len {
            0 => Self::default(),
            1 => {
                inline.len = 0;
                Self::from_groups(Inputs::One(unsafe { inline.buf[0].assume_init_read() }))
            }
            2..=4 if total_len <= u32::MAX as usize => {
                inline.rows = total_len as u32;
                Self::from_groups(Inputs::Inline(inline))
            }
            len => {
                let count = usize::from(len);
                inline.len = 0;
                let mut uninit = Arc::<[Arc<Group>]>::new_uninit_slice(count);
                let dst = Arc::get_mut(&mut uninit).unwrap();
                for i in 0..count {
                    dst[i].write(unsafe { inline.buf[i].assume_init_read() });
                }
                let joined = unsafe { uninit.assume_init() };
                Self::from_groups(Inputs::Joined(joined, total_len))
            }
        }
    }

    pub fn len(&self) -> usize {
        match &self.groups {
            Inputs::Empty => 0,
            Inputs::One(group) => group.rows.len(),
            Inputs::Inline(inline) => inline.rows as usize,
            Inputs::Joined(_, len) => *len,
            Inputs::Split { tail, .. } => tail.rows as usize,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0 && self.private_slabs.is_empty()
    }

    pub fn last(&self) -> Option<&PhysicalUse> {
        let (a, b) = self.group_slices();
        b.last().or_else(|| a.last())?.rows.last()
    }

    pub fn iter(&self) -> impl Iterator<Item = &PhysicalUse> + Clone {
        let (a, b) = self.group_slices();
        a.iter().chain(b).flat_map(|group| group.rows.iter())
    }

    #[inline]
    pub(crate) fn group_count(&self) -> usize {
        let (a, b) = self.group_slices();
        a.len() + b.len()
    }

    #[inline]
    pub(crate) fn group_slices(&self) -> (&[Arc<Group>], &[Arc<Group>]) {
        match &self.groups {
            Inputs::Empty => (&[], &[]),
            Inputs::One(group) => (std::slice::from_ref(group), &[]),
            Inputs::Inline(inline) => (inline.as_slice(), &[]),
            Inputs::Joined(groups, _) => (groups, &[]),
            Inputs::Split { base, tail } => (base, tail.as_slice()),
        }
    }

    /// Charge the owned rows and a bound on their lazy admission metadata.
    /// Compositions share their child groups rather than duplicating rows.
    pub(crate) fn metadata_bytes(&self) -> usize {
        let joined = match &self.groups {
            Inputs::Joined(groups, _) | Inputs::Split { base: groups, .. } => {
                2 * std::mem::size_of::<usize>() + std::mem::size_of_val(groups.as_ref())
            }
            _ => 0,
        };
        let (a, b) = self.group_slices();
        joined
            + a.iter()
                .chain(b)
                .map(|group| {
                    std::mem::size_of::<Group>()
                        + 2 * std::mem::size_of::<usize>()
                        + match &group.rows {
                            GroupRows::One(_) | GroupRows::Two(_) => 0,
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
