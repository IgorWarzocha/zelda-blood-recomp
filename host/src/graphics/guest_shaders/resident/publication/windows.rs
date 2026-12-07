//! Resolve declared buffer-owner windows into physical uses for coherency,
//! image aliasing, and buffer hazards. Global shader VA translation lives in
//! the device's persistent 2-level GPU page table.
use super::*;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::Mutex;

#[derive(Default)]
struct FastHash(u64);

impl Hasher for FastHash {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            let v = u64::from_ne_bytes(chunk.try_into().unwrap());
            self.0 = (self.0 ^ v).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
        for &b in chunks.remainder() {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0 ^ i).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.write_u64(u64::from(i));
    }
    #[inline]
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 32)
    }
}

type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FastHash>>;

#[derive(Default)]
pub(super) struct Windows {
    current: Option<Arc<Resolved>>,
    proof: MappingProof,
    rows: Rows,
    ranges: FastMap<Range, Admission>,
}

struct Admission {
    proof: MappingProof,
    mapped: mappings::WindowMapping,
}

/// Compact 24-byte pre-validated host-qualified SSBO span for one contiguous dense physical window.
#[derive(Clone, Copy)]
pub(super) struct CompactSsboHint {
    pub guest: u64,
    pub phys: u64,
    pub bytes: u32,
    pub access: u16,
    pub slot: u8,
}

impl CompactSsboHint {
    #[inline]
    fn from_window(w: &roots::Window, phys: u64, pt_limit: u64) -> Option<Self> {
        let guest = w.range.address;
        let bytes = w.range.size;
        if w.ssbo_slot >= 16
            || w.access == 0
            || guest == 0
            || phys == 0
            || bytes == 0
            || bytes > u64::from(u32::MAX)
            || (guest & 0xFFF) != (phys & 0xFFF)
            || guest.checked_add(bytes).is_none_or(|end| end > pt_limit)
            || phys.checked_add(bytes).is_none()
        {
            return None;
        }
        Some(Self {
            guest,
            phys,
            bytes: bytes as u32,
            access: w.access as u16,
            slot: w.ssbo_slot,
        })
    }
}

pub(super) type DenseSsboList = smallvec::SmallVec<[CompactSsboHint; 8]>;

/// Per-stage dynamic physical inputs. Each declared window contributes its own
/// single-window group, so the inline capacity covers every bound UBO and SSBO
/// window plus lookup and guest-span groups without spilling.
pub(super) type DynamicUses = smallvec::SmallVec<[nvn::PhysicalInputs; 32]>;

pub(super) struct Resolved {
    input: Arc<[roots::Window]>,
    pub uses: nvn::PhysicalInputs,
    pub holes: Arc<[nvn::MapVacancy]>,
    pub ssbo_dense: DenseSsboList,
}

const SMALL_DEDUP_CAP: usize = 32;
const MAX_CACHED_ROWS: usize = 64;
const THREAD_SINGLE_SETS: usize = 512;
const THREAD_SINGLE_WAYS: usize = 4;
const THREAD_SINGLE_LEN: usize = THREAD_SINGLE_SETS * THREAD_SINGLE_WAYS;
const THREAD_DENSE_SETS: usize = 128;
const THREAD_DENSE_WAYS: usize = 2;
const THREAD_DENSE_LEN: usize = THREAD_DENSE_SETS * THREAD_DENSE_WAYS;
const THREAD_DENSE_SEEN_LEN: usize = 256;
const THREAD_SPARSE_CAP: usize = 8;

fn finalize_holes(
    mut holes: Vec<nvn::MapVacancy>,
    empty_holes: &Arc<[nvn::MapVacancy]>,
) -> Arc<[nvn::MapVacancy]> {
    if holes.is_empty() {
        empty_holes.clone()
    } else {
        holes.sort_unstable_by_key(nvn::MapVacancy::identity);
        holes.dedup_by_key(|hole| hole.identity());
        holes.into()
    }
}

struct SingleWindowEntry {
    range: Range,
    write: bool,
    cut: (u64, u64),
    checked_revision: u64,
    /// Cached exact-size physical address (`0` when size mismatches) so SSBO hint
    /// collection skips chasing `PhysicalInputs -> PhysicalSlice` on cache hits.
    phys_address: u64,
    uses: nvn::PhysicalInputs,
}

struct DenseWindowEntry {
    input: std::sync::Weak<[roots::Window]>,
    cut: (u64, u64),
    checked_revision: u64,
    uses: nvn::PhysicalInputs,
    ssbo_dense: DenseSsboList,
}

struct SparseWindowEntry {
    key: u64,
    resolved: Arc<Resolved>,
    proof: MappingProof,
}

pub(super) struct ThreadWindows {
    swept_revision: u64,
    rows: Rows,
    /// Compact 16 KB L1-resident SoA tags parallel to `single` (`0` = empty).
    single_tags: Vec<u64>,
    single: Vec<Option<SingleWindowEntry>>,
    /// Compact 2 KB L1-resident SoA pointer tags parallel to `recent_dense` (`0` = empty).
    dense_tags: Vec<usize>,
    recent_dense: Vec<Option<DenseWindowEntry>>,
    /// 2-hit admission filter for `recent_dense`: prevents 1-shot per-object
    /// `Arc<[Window]>` slices from allocating `PhysicalInputs::join` and
    /// thrashing `recent_dense` evictions on every draw.
    seen_dense: [usize; THREAD_DENSE_SEEN_LEN],
    sparse: smallvec::SmallVec<[SparseWindowEntry; THREAD_SPARSE_CAP]>,
}

impl ThreadWindows {
    pub(super) const fn new() -> Self {
        Self {
            swept_revision: 0,
            rows: Rows::new(),
            single_tags: Vec::new(),
            single: Vec::new(),
            dense_tags: Vec::new(),
            recent_dense: Vec::new(),
            seen_dense: [0; THREAD_DENSE_SEEN_LEN],
            sparse: smallvec::SmallVec::new_const(),
        }
    }

    pub(super) fn clear(
        &mut self,
        dropped_uses: &mut Vec<nvn::PhysicalInputs>,
        dropped_resolved: &mut Vec<Arc<Resolved>>,
    ) {
        self.single_tags.fill(0);
        for slot in &mut self.single {
            if let Some(evicted) = slot.take() {
                dropped_uses.push(evicted.uses);
            }
        }
        self.dense_tags.fill(0);
        for slot in &mut self.recent_dense {
            if let Some(evicted) = slot.take() {
                dropped_uses.push(evicted.uses);
            }
        }
        self.seen_dense.fill(0);
        for entry in self.sparse.drain(..) {
            dropped_resolved.push(entry.resolved);
        }
        self.rows = Rows::new();
    }

    #[inline]
    pub(super) fn bind_span(
        &mut self,
        device: &Device,
        range: Range,
    ) -> Option<(nvn::BindingSpan, PhysicalSlice)> {
        self.rows.begin();
        self.rows.bind_with_span(device, range)
    }

    #[inline]
    pub(super) fn remember_span(&mut self, span: nvn::BindingSpan, device: &Device) {
        self.rows.begin();
        self.rows.admit(span);
        self.rows.trim(device);
    }

    #[inline]
    fn ensure_single(&mut self) {
        if self.single.is_empty() {
            self.single_tags.resize(THREAD_SINGLE_LEN, 0);
            self.single.resize_with(THREAD_SINGLE_LEN, || None);
        }
    }

    #[inline]
    fn ensure_dense(&mut self) {
        if self.recent_dense.is_empty() {
            self.dense_tags.resize(THREAD_DENSE_LEN, 0);
            self.recent_dense.resize_with(THREAD_DENSE_LEN, || None);
        }
    }
}

#[inline]
fn single_window_tag(range: Range, write: bool) -> u64 {
    let mut h = range.address.wrapping_mul(0x517c_c1b7_2722_0a95);
    h ^= range.size.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    h ^= u64::from(write).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    (h ^ (h >> 32)).max(1)
}

#[inline]
fn dense_window_hash(input_ptr: usize) -> usize {
    let h = (input_ptr as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    (h ^ (h >> 32)) as usize
}

#[inline]
fn single_window_set(range: Range, write: bool) -> usize {
    let mut h = range.address.wrapping_mul(0x517c_c1b7_2722_0a95);
    h ^= range.size.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    h ^= u64::from(write);
    (((h ^ (h >> 32)) >> 8) as usize) & (THREAD_SINGLE_SETS - 1)
}

#[inline]
fn is_disjoint(input: &[roots::Window]) -> bool {
    input.windows(2).all(|pair| {
        let first = pair[0].range;
        first
            .address
            .checked_add(first.size)
            .is_some_and(|end| end <= pair[1].range.address)
    })
}

impl ThreadWindows {
    fn sweep(
        &mut self,
        device: &Device,
        revision: u64,
        dropped_uses: &mut Vec<nvn::PhysicalInputs>,
        dropped_resolved: &mut Vec<Arc<Resolved>>,
    ) {
        for (idx, slot) in self.single.iter_mut().enumerate() {
            if let Some(entry) = slot {
                if entry.uses.iter().all(|u| u.range.mappings_current()) {
                    entry.checked_revision = revision;
                } else if let Some(evicted) = slot.take() {
                    self.single_tags[idx] = 0;
                    dropped_uses.push(evicted.uses);
                }
            }
        }
        for (idx, slot) in self.recent_dense.iter_mut().enumerate() {
            if let Some(entry) = slot {
                if entry.input.strong_count() != 0
                    && entry.uses.iter().all(|u| u.range.mappings_current())
                {
                    entry.checked_revision = revision;
                } else if let Some(evicted) = slot.take() {
                    self.dense_tags[idx] = 0;
                    dropped_uses.push(evicted.uses);
                }
            }
        }
        let mut i = 0;
        while i < self.sparse.len() {
            let keep = self.sparse[i]
                .resolved
                .uses
                .iter()
                .all(|u| u.range.mappings_current())
                && self.sparse[i]
                    .resolved
                    .holes
                    .iter()
                    .all(nvn::MapVacancy::current);
            if keep {
                i += 1;
            } else {
                dropped_resolved.push(self.sparse.remove(i).resolved);
            }
        }
        self.rows.sweep_revoked(device);
        self.swept_revision = revision;
    }

    fn insert_single(
        &mut self,
        base: usize,
        tag: u64,
        entry: SingleWindowEntry,
        dropped_uses: &mut Vec<nvn::PhysicalInputs>,
    ) {
        self.ensure_single();
        if let Some(evicted) = self.single[base + THREAD_SINGLE_WAYS - 1].take() {
            dropped_uses.push(evicted.uses);
        }
        self.single_tags[base..base + THREAD_SINGLE_WAYS].rotate_right(1);
        self.single[base..base + THREAD_SINGLE_WAYS].rotate_right(1);
        self.single_tags[base] = tag;
        self.single[base] = Some(entry);
    }

    fn insert_dense(
        &mut self,
        base: usize,
        input_ptr_usize: usize,
        entry: DenseWindowEntry,
        dropped_uses: &mut Vec<nvn::PhysicalInputs>,
    ) {
        self.ensure_dense();
        if self.dense_tags[base] == 0
            || self.recent_dense[base]
                .as_ref()
                .is_none_or(|e| e.input.strong_count() == 0)
        {
            self.dense_tags[base] = input_ptr_usize;
            if let Some(old) = self.recent_dense[base].replace(entry) {
                dropped_uses.push(old.uses);
            }
            return;
        }
        let old_tag = std::mem::replace(&mut self.dense_tags[base], input_ptr_usize);
        self.dense_tags[base + 1] = old_tag;
        let old_mru = self.recent_dense[base].replace(entry);
        if let Some(evicted) = std::mem::replace(&mut self.recent_dense[base + 1], old_mru) {
            dropped_uses.push(evicted.uses);
        }
    }

    fn lookup_sparse_ptr(
        &mut self,
        input: &Arc<[roots::Window]>,
        device: &Device,
        dropped_resolved: &mut Vec<Arc<Resolved>>,
    ) -> Option<Arc<Resolved>> {
        let mut i = 0;
        while i < self.sparse.len() {
            if Arc::ptr_eq(&self.sparse[i].resolved.input, input) {
                let entry = &self.sparse[i];
                if !entry.proof.admitted_by(device) {
                    i += 1;
                    continue;
                }
                if entry.proof.current(
                    device,
                    entry.resolved.uses.iter(),
                    &[],
                    &entry.resolved.holes,
                ) {
                    let hit = entry.resolved.clone();
                    if i != 0 {
                        self.sparse[..=i].rotate_right(1);
                    }
                    return Some(hit);
                }
                dropped_resolved.push(self.sparse.remove(i).resolved);
                continue;
            }
            i += 1;
        }
        None
    }

    fn remember_sparse(
        &mut self,
        key: u64,
        resolved: Arc<Resolved>,
        proof: MappingProof,
        dropped_resolved: &mut Vec<Arc<Resolved>>,
    ) {
        if let Some(pos) = self.sparse.iter().position(|e| {
            e.key == key
                && (Arc::ptr_eq(&e.resolved.input, &resolved.input)
                    || e.resolved.input.as_ref() == resolved.input.as_ref())
        }) {
            let old = self.sparse.remove(pos);
            dropped_resolved.push(old.resolved);
        }
        if self.sparse.len() >= THREAD_SPARSE_CAP
            && let Some(old) = self.sparse.pop()
        {
            dropped_resolved.push(old.resolved);
        }
        self.sparse.insert(
            0,
            SparseWindowEntry {
                key,
                resolved,
                proof,
            },
        );
    }

    fn resolve_sparse(
        &mut self,
        input: &Arc<[roots::Window]>,
        shared: Option<&SharedWindows>,
        device: &Device,
        mut prefetched: Option<(Range, mappings::WindowMapping)>,
        work: &mut Work<'_>,
        empty_holes: &Arc<[nvn::MapVacancy]>,
        dropped_resolved: &mut Vec<Arc<Resolved>>,
    ) -> Result<Arc<Resolved>, BootFault> {
        let key = SharedWindows::key(input);
        let mut i = 0;
        while i < self.sparse.len() {
            if self.sparse[i].key == key
                && (Arc::ptr_eq(&self.sparse[i].resolved.input, input)
                    || self.sparse[i].resolved.input.as_ref() == input.as_ref())
            {
                let entry = &self.sparse[i];
                if !entry.proof.admitted_by(device) {
                    i += 1;
                    continue;
                }
                if entry
                    .resolved
                    .uses
                    .iter()
                    .next()
                    .is_none_or(|u| device.owns_physical(&u.range))
                    && entry.proof.current(
                        device,
                        entry.resolved.uses.iter(),
                        &[],
                        &entry.resolved.holes,
                    )
                {
                    work.product_lends += 1;
                    let hit = entry.resolved.clone();
                    if i != 0 {
                        self.sparse[..=i].rotate_right(1);
                    }
                    return Ok(hit);
                }
                dropped_resolved.push(self.sparse.remove(i).resolved);
                continue;
            }
            i += 1;
        }
        if let Some(shared) = shared
            && let Some((current, proof)) = shared.lend(key, input, device)
        {
            work.product_lends += 1;
            self.remember_sparse(key, current.clone(), proof, dropped_resolved);
            return Ok(current);
        }
        let proof = MappingProof::capture(device);
        let mut ranges: Option<FastMap<Range, mappings::WindowMapping>> = None;
        let pt_limit = u64::from(device.page_table_entries()) << 12;
        let mut uses = Vec::<PhysicalUse>::with_capacity(input.len());
        let mut holes = Vec::new();
        let mut ssbo_dense = DenseSsboList::new();
        let mut dedup = RangeDedup::new(is_disjoint(input), input.len());
        for window in input.iter() {
            let piece_uses = &mut work.piece_uses;
            let write = window.access & n::ACCESS_WRITE != 0;
            if let Some(slice) = self.rows.bind(device, window.range) {
                work.row_loans += 1;
                if slice.size() == window.range.size
                    && let Some(hint) =
                        CompactSsboHint::from_window(window, slice.address(), pt_limit)
                {
                    ssbo_dense.push(hint);
                }
                dedup.record(window.range, slice, write, &mut uses, piece_uses);
                continue;
            }
            let map = ranges.get_or_insert_with(FastMap::default);
            use std::collections::hash_map::Entry;
            let mapped = match map.entry(window.range) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let resolved = if let Some((r, m)) = prefetched.take() {
                        if r == window.range {
                            m
                        } else {
                            prefetched = Some((r, m));
                            work.coverage_queries += 1;
                            mappings::WindowMapping::resolve(device, window.range)?
                        }
                    } else {
                        work.coverage_queries += 1;
                        mappings::WindowMapping::resolve(device, window.range)?
                    };
                    let mapped = match resolved.into_span(device) {
                        Ok((row, slice)) => {
                            self.rows.admit(row);
                            work.row_admissions += 1;
                            if slice.size() == window.range.size
                                && let Some(hint) =
                                    CompactSsboHint::from_window(window, slice.address(), pt_limit)
                            {
                                ssbo_dense.push(hint);
                            }
                            dedup.record(window.range, slice, write, &mut uses, piece_uses);
                            continue;
                        }
                        Err(mapped) => mapped,
                    };
                    holes.extend_from_slice(&mapped.holes);
                    entry.insert(mapped)
                }
            };
            for span in mapped
                .binding_spans()
                .iter()
                .filter(|span| span.current(device))
            {
                self.rows.admit(span.clone());
                work.row_admissions += 1;
            }
            for (range, slice) in mapped.pieces() {
                dedup.record(range, slice.clone(), write, &mut uses, piece_uses);
            }
        }
        self.rows.trim(device);
        let current = Arc::new(Resolved {
            input: input.clone(),
            uses: uses.into(),
            holes: finalize_holes(holes, empty_holes),
            ssbo_dense,
        });
        work.product_builds += 1;
        if let Some(shared) = shared {
            shared.publish(key, &current, proof.clone(), device);
        }
        self.remember_sparse(key, current.clone(), proof, dropped_resolved);
        Ok(current)
    }
}

/// Resolve declared buffer-owner windows dynamically on the calling worker
/// thread without locking `StageSite::publication` or `SharedWindows` for
/// dense pool-backed windows, and without building a multi-row `Plan` per draw.
///
/// Every dense window is lent from the content-keyed single-window table and
/// pushed as its own group. A per-object UBO or SSBO change therefore misses
/// only that window; the unchanged global windows keep hitting, and no
/// intermediate joined group slice is allocated, cached or evicted per draw.
/// The stage's final `join_with_private_slices` flattens groups in the same
/// operand order either way.
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_dynamic_in(
    tl: &mut ThreadWindows,
    spans: &mut super::banks::ThreadSpans,
    input: &Arc<[roots::Window]>,
    shared: Option<&SharedWindows>,
    device: &Device,
    revision: u64,
    cut: (u64, u64),
    empty_holes: &Arc<[nvn::MapVacancy]>,
    out_uses: &mut DynamicUses,
    mut pack_hints: Option<(
        &[u8],
        &mut [std::mem::MaybeUninit<u32>; 16 * n::MEMORY_SPAN_WORDS],
        &mut Option<u32>,
    )>,
    dropped_uses: &mut Vec<nvn::PhysicalInputs>,
    dropped_resolved: &mut Vec<Arc<Resolved>>,
) -> Result<Arc<[nvn::MapVacancy]>, BootFault> {
    if input.is_empty() {
        return Ok(empty_holes.clone());
    }
    let mut work = Work::new(device);
    if revision.wrapping_sub(tl.swept_revision) >= 64 {
        tl.sweep(device, revision, dropped_uses, dropped_resolved);
    }
    // Fast path: whole-slice dense cache keyed by interned `Arc<[Window]>` pointer.
    // Skips dedup, N single-window hashes/probes, N PhysicalInputs clones/drops, and hint repacking.
    let input_ptr = Arc::as_ptr(input);
    let input_ptr_usize = input_ptr as *const () as usize;
    let dense_hash = dense_window_hash(input_ptr_usize);
    let dense_base = (dense_hash & (THREAD_DENSE_SETS - 1)) * THREAD_DENSE_WAYS;
    if !tl.dense_tags.is_empty() {
        for way in 0..THREAD_DENSE_WAYS {
            let idx = dense_base + way;
            if tl.dense_tags[idx] != input_ptr_usize {
                continue;
            }
            let mut stale = false;
            if let Some(e) = &mut tl.recent_dense[idx]
                && std::ptr::eq(e.input.as_ptr(), input_ptr)
                && e.cut.0 <= cut.0
                && e.cut.1 <= cut.1
            {
                if e.checked_revision == revision
                    || e.uses.iter().all(|u| u.range.mappings_current())
                {
                    e.checked_revision = revision;
                    out_uses.push(e.uses.clone());
                    if let Some((slots, out_words, out_count)) = pack_hints {
                        *out_count = super::pack_ssbo_hints(slots, &e.ssbo_dense, out_words);
                    }
                    if way != 0 {
                        tl.dense_tags.swap(dense_base, idx);
                        tl.recent_dense.swap(dense_base, idx);
                    }
                    work.product_lends += 1;
                    return Ok(empty_holes.clone());
                }
                stale = true;
            }
            if stale && let Some(evicted) = tl.recent_dense[idx].take() {
                tl.dense_tags[idx] = 0;
                dropped_uses.push(evicted.uses);
            }
        }
    }
    if !tl.sparse.is_empty()
        && let Some(resolved) = tl.lookup_sparse_ptr(input, device, dropped_resolved)
    {
        work.product_lends += 1;
        out_uses.push(resolved.uses.clone());
        if let Some((slots, out_words, out_count)) = pack_hints {
            *out_count = super::pack_ssbo_hints(slots, &resolved.ssbo_dense, out_words);
        }
        return Ok(resolved.holes.clone());
    }
    let seen_slot = dense_hash & (THREAD_DENSE_SEEN_LEN - 1);
    let promote_dense = tl.seen_dense[seen_slot] == input_ptr_usize;
    tl.seen_dense[seen_slot] = input_ptr_usize;
    let wants_hints = pack_hints.is_some() || promote_dense;

    // Single-pass dedup carrying SSBO metadata inline (avoids separate `is_disjoint`,
    // `has_ssbo`, and O(N^2) `resolved_phys` scans on the hot path).
    let mut single_entry = [(
        Range {
            address: 0,
            size: 0,
        },
        false,
        u8::MAX,
        0u32,
    ); 1];
    let mut unique_buf: smallvec::SmallVec<[(Range, bool, u8, u32); 32]> =
        smallvec::SmallVec::new();
    let mut dup_ssbo = false;
    let mut any_ssbo = false;
    let unique: &[(Range, bool, u8, u32)] = if input.len() == 1 {
        let w = input[0];
        any_ssbo = w.ssbo_slot < 16;
        single_entry[0] = (
            w.range,
            w.access & n::ACCESS_WRITE != 0,
            w.ssbo_slot,
            w.access,
        );
        &single_entry
    } else {
        let mut seen_mask = 0u64;
        for w in input.iter() {
            let write = w.access & n::ACCESS_WRITE != 0;
            let is_ssbo = w.ssbo_slot < 16;
            any_ssbo |= is_ssbo;
            let bit = 1u64 << (((w.range.address >> 6) ^ (w.range.address >> 14)) & 63);
            if (seen_mask & bit) != 0
                && let Some(existing) = unique_buf.iter_mut().find(|(r, ..)| *r == w.range)
            {
                existing.1 |= write;
                if is_ssbo {
                    if existing.2 == u8::MAX {
                        existing.2 = w.ssbo_slot;
                        existing.3 = w.access;
                    } else if existing.2 != w.ssbo_slot {
                        dup_ssbo = true;
                    } else {
                        existing.3 |= w.access;
                    }
                }
            } else {
                seen_mask |= bit;
                unique_buf.push((w.range, write, w.ssbo_slot, w.access));
            }
        }
        &unique_buf
    };

    let collect_hints = any_ssbo && wants_hints;
    let pt_limit = if collect_hints {
        u64::from(device.page_table_entries()) << 12
    } else {
        0
    };
    let mut ssbo_dense = DenseSsboList::new();
    let mut dup_phys: smallvec::SmallVec<[(Range, u64); 16]> = smallvec::SmallVec::new();
    let base_out_len = out_uses.len();
    let mut rows_begun = false;

    for &(range, write, ssbo_slot, access) in unique {
        let set_base = single_window_set(range, write) * THREAD_SINGLE_WAYS;
        let single_tag = single_window_tag(range, write);
        let mut hit = None;
        if !tl.single_tags.is_empty() {
            for way in 0..THREAD_SINGLE_WAYS {
                let idx = set_base + way;
                if tl.single_tags[idx] != single_tag {
                    continue;
                }
                let mut stale = false;
                if let Some(e) = &mut tl.single[idx]
                    && e.range == range
                    && e.write == write
                    && e.cut.0 <= cut.0
                    && e.cut.1 <= cut.1
                {
                    if e.checked_revision == revision
                        || e.uses.iter().all(|u| u.range.mappings_current())
                    {
                        e.checked_revision = revision;
                        hit = Some((way, e.uses.clone(), e.phys_address));
                        break;
                    }
                    stale = true;
                }
                if stale && let Some(evicted) = tl.single[idx].take() {
                    tl.single_tags[idx] = 0;
                    dropped_uses.push(evicted.uses);
                }
            }
        }
        if let Some((way, uses, phys)) = hit {
            if way != 0 {
                tl.single_tags.swap(set_base, set_base + way);
                tl.single.swap(set_base, set_base + way);
            }
            if collect_hints && (ssbo_slot < 16 || dup_ssbo) && phys != 0 {
                if dup_ssbo {
                    dup_phys.push((range, phys));
                } else if let Some(hint) = CompactSsboHint::from_window(
                    &roots::Window {
                        range,
                        access,
                        ssbo_slot,
                    },
                    phys,
                    pt_limit,
                ) {
                    ssbo_dense.push(hint);
                }
            }
            work.exact_lends += 1;
            out_uses.push(uses);
            continue;
        }
        if !rows_begun {
            tl.rows.begin();
            rows_begun = true;
        }
        let slice = if let Some(slice) = tl.rows.bind(device, range) {
            work.row_loans += 1;
            slice
        } else if let Some((span, slice)) = spans.bind(device, range) {
            tl.rows.admit(span);
            tl.rows.trim(device);
            work.row_loans += 1;
            work.row_admissions += 1;
            slice
        } else {
            work.coverage_queries += 1;
            let mapped = mappings::WindowMapping::resolve(device, range)?;
            match mapped.into_span(device) {
                Ok((row, slice)) => {
                    tl.rows.admit(row);
                    tl.rows.trim(device);
                    work.row_admissions += 1;
                    slice
                }
                Err(mapped) => {
                    out_uses.truncate(base_out_len);
                    let resolved = tl.resolve_sparse(
                        input,
                        shared,
                        device,
                        Some((range, mapped)),
                        &mut work,
                        empty_holes,
                        dropped_resolved,
                    )?;
                    out_uses.push(resolved.uses.clone());
                    if let Some((slots, out_words, out_count)) = &mut pack_hints {
                        **out_count =
                            super::pack_ssbo_hints(slots, &resolved.ssbo_dense, out_words);
                    }
                    return Ok(resolved.holes.clone());
                }
            }
        };
        let phys_address = if slice.size() == range.size {
            slice.address()
        } else {
            0
        };
        if collect_hints && (ssbo_slot < 16 || dup_ssbo) && phys_address != 0 {
            if dup_ssbo {
                dup_phys.push((range, phys_address));
            } else if let Some(hint) = CompactSsboHint::from_window(
                &roots::Window {
                    range,
                    access,
                    ssbo_slot,
                },
                phys_address,
                pt_limit,
            ) {
                ssbo_dense.push(hint);
            }
        }
        work.piece_uses += 1;
        let uses = nvn::PhysicalInputs::single(PhysicalUse {
            range: slice,
            write,
            read_role: nvn::PhysicalReadRole::Storage,
        });
        tl.insert_single(
            set_base,
            single_tag,
            SingleWindowEntry {
                range,
                write,
                cut,
                checked_revision: revision,
                phys_address,
                uses: uses.clone(),
            },
            dropped_uses,
        );
        out_uses.push(uses);
    }
    if collect_hints {
        if dup_ssbo {
            for w in input.iter().filter(|w| w.ssbo_slot < 16) {
                if let Some(&(_, phys)) = dup_phys.iter().find(|&&(r, _)| r == w.range)
                    && let Some(hint) = CompactSsboHint::from_window(w, phys, pt_limit)
                {
                    ssbo_dense.push(hint);
                }
            }
        }
        if let Some((slots, out_words, out_count)) = pack_hints {
            *out_count = super::pack_ssbo_hints(slots, &ssbo_dense, out_words);
        }
    }
    // Only join + admit into `recent_dense` on the 2nd sighting of the same
    // interned `Arc<[Window]>`. 1-shot per-object draws leave their single-window
    // groups in `out_uses` for `combine_uses` to flatten in one pass with zero
    // intermediate `PhysicalInputs::join` allocation or eviction drop.
    if promote_dense {
        let joined = if out_uses.len() == base_out_len + 1 {
            out_uses[base_out_len].clone()
        } else {
            let joined = nvn::PhysicalInputs::join(out_uses.drain(base_out_len..));
            out_uses.push(joined.clone());
            joined
        };
        tl.insert_dense(
            dense_base,
            input_ptr_usize,
            DenseWindowEntry {
                input: Arc::downgrade(input),
                cut,
                checked_revision: revision,
                uses: joined,
                ssbo_dense,
            },
            dropped_uses,
        );
    }
    Ok(empty_holes.clone())
}

pub(super) fn resolve_dynamic(
    input: &Arc<[roots::Window]>,
    shared: Option<&SharedWindows>,
    device: &Device,
    out_uses: &mut DynamicUses,
    pack_hints: Option<(
        &[u8],
        &mut [std::mem::MaybeUninit<u32>; 16 * n::MEMORY_SPAN_WORDS],
        &mut Option<u32>,
    )>,
) -> Result<Arc<[nvn::MapVacancy]>, BootFault> {
    if input.is_empty() {
        return Ok(super::empty_holes());
    }
    let revision = device.mapping_revision();
    let cut = device.mapping_cut();
    let mut dropped_uses: Vec<nvn::PhysicalInputs> = Vec::new();
    let mut dropped_resolved: Vec<Arc<Resolved>> = Vec::new();
    let result = super::with_thread_windows_for_device(device, |tl, spans, empty_holes| {
        resolve_dynamic_in(
            tl,
            spans,
            input,
            shared,
            device,
            revision,
            cut,
            empty_holes,
            out_uses,
            pack_hints,
            &mut dropped_uses,
            &mut dropped_resolved,
        )
    });
    drop(dropped_uses);
    drop(dropped_resolved);
    result
}

fn remember_thread_window_span(span: nvn::BindingSpan, device: &Device) {
    super::with_thread_windows_for_device(device, |tl, _, _| tl.remember_span(span, device));
}

enum RangeDedup {
    Disjoint,
    Small {
        entries: [(Range, usize); SMALL_DEDUP_CAP],
        len: usize,
    },
    Map(FastMap<Range, usize>),
}

impl RangeDedup {
    fn new(disjoint: bool, hint: usize) -> Self {
        if disjoint {
            Self::Disjoint
        } else if hint <= SMALL_DEDUP_CAP {
            Self::Small {
                entries: [(
                    Range {
                        address: 0,
                        size: 0,
                    },
                    0,
                ); SMALL_DEDUP_CAP],
                len: 0,
            }
        } else {
            Self::Map(FastMap::with_capacity_and_hasher(hint, Default::default()))
        }
    }

    #[inline]
    fn record(
        &mut self,
        range: Range,
        slice: PhysicalSlice,
        write: bool,
        uses: &mut Vec<PhysicalUse>,
        piece_uses: &mut usize,
    ) {
        match self {
            Self::Disjoint => {
                *piece_uses += 1;
                uses.push(PhysicalUse {
                    range: slice,
                    write,
                    read_role: nvn::PhysicalReadRole::Storage,
                });
            }
            Self::Small { entries, len } => {
                for &(existing, index) in &entries[..*len] {
                    if existing == range {
                        uses[index].write |= write;
                        return;
                    }
                }
                let index = uses.len();
                *piece_uses += 1;
                uses.push(PhysicalUse {
                    range: slice,
                    write,
                    read_role: nvn::PhysicalReadRole::Storage,
                });
                if *len < SMALL_DEDUP_CAP {
                    entries[*len] = (range, index);
                    *len += 1;
                } else {
                    let mut map =
                        FastMap::with_capacity_and_hasher(SMALL_DEDUP_CAP * 2, Default::default());
                    for &(existing, idx) in &entries[..*len] {
                        map.insert(existing, idx);
                    }
                    map.insert(range, index);
                    *self = Self::Map(map);
                }
            }
            Self::Map(map) => {
                let index = *map.entry(range).or_insert_with(|| {
                    let index = uses.len();
                    *piece_uses += 1;
                    uses.push(PhysicalUse {
                        range: slice,
                        write,
                        read_role: nvn::PhysicalReadRole::Storage,
                    });
                    index
                });
                uses[index].write |= write;
            }
        }
    }
}

impl Windows {
    fn empty() -> Arc<Resolved> {
        static EMPTY: std::sync::OnceLock<Arc<Resolved>> = std::sync::OnceLock::new();
        EMPTY
            .get_or_init(|| {
                Arc::new(Resolved {
                    input: Arc::default(),
                    uses: nvn::PhysicalInputs::default(),
                    holes: Arc::from([]),
                    ssbo_dense: DenseSsboList::new(),
                })
            })
            .clone()
    }

    pub fn bind(
        &mut self,
        input: &Arc<[roots::Window]>,
        shared: &SharedWindows,
        device: &Device,
    ) -> Result<Arc<Resolved>, BootFault> {
        if input.is_empty() {
            return Ok(Self::empty());
        }
        let mut work = Work::new(device);
        if let Some(current) = &self.current
            && (Arc::ptr_eq(&current.input, input) || current.input.as_ref() == input.as_ref())
            && self
                .proof
                .current(device, current.uses.iter(), &[], &current.holes)
        {
            work.product_lends = 1;
            return Ok(current.clone());
        }
        self.current = None;
        // Cold stage sites share one product per exact window definition.
        let key = SharedWindows::key(input);
        if let Some((current, proof)) = shared.lend(key, input, device) {
            work.product_lends = 1;
            self.proof = proof.clone();
            self.current = Some(current.clone());
            return Ok(current);
        }
        let proof = MappingProof::capture(device);
        let mut prior = std::mem::take(&mut self.ranges);
        let mut ranges: Option<FastMap<Range, Admission>> = None;
        let mut rows = std::mem::take(&mut self.rows);
        rows.begin();
        let disjoint = is_disjoint(input);
        let pt_limit = u64::from(device.page_table_entries()) << 12;
        let mut uses = Vec::<PhysicalUse>::with_capacity(input.len());
        let mut holes = Vec::new();
        let mut ssbo_dense = DenseSsboList::new();
        let mut dedup = RangeDedup::new(disjoint, input.len());
        for window in input.iter() {
            let piece_uses = &mut work.piece_uses;
            let write = window.access & n::ACCESS_WRITE != 0;
            if let Some(slice) = rows.bind(device, window.range) {
                work.row_loans += 1;
                if slice.size() == window.range.size
                    && let Some(hint) =
                        CompactSsboHint::from_window(window, slice.address(), pt_limit)
                {
                    ssbo_dense.push(hint);
                }
                dedup.record(window.range, slice, write, &mut uses, piece_uses);
                continue;
            }
            let ranges_map = ranges.get_or_insert_with(FastMap::default);
            use std::collections::hash_map::Entry;
            let mapping = match ranges_map.entry(window.range) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let admission = if let Some(old) = prior.remove(&window.range)
                        && old.proof.current_with(device, &old.mapped.holes, || {
                            old.mapped.mappings_current()
                        }) {
                        work.exact_lends += 1;
                        old
                    } else {
                        work.coverage_queries += 1;
                        Admission {
                            proof: MappingProof::capture(device),
                            mapped: mappings::WindowMapping::resolve(device, window.range)?,
                        }
                    };
                    let mapped = match admission.mapped.into_span(device) {
                        Ok((row, slice)) => {
                            remember_thread_window_span(row.clone(), device);
                            rows.admit(row);
                            work.row_admissions += 1;
                            if slice.size() == window.range.size
                                && let Some(hint) =
                                    CompactSsboHint::from_window(window, slice.address(), pt_limit)
                            {
                                ssbo_dense.push(hint);
                            }
                            dedup.record(window.range, slice, write, &mut uses, piece_uses);
                            continue;
                        }
                        Err(mapped) => mapped,
                    };
                    holes.extend_from_slice(&mapped.holes);
                    entry.insert(Admission {
                        proof: admission.proof,
                        mapped,
                    })
                }
            };
            for span in mapping
                .mapped
                .binding_spans()
                .iter()
                .filter(|span| span.current(device))
            {
                remember_thread_window_span(span.clone(), device);
                rows.admit(span.clone());
                work.row_admissions += 1;
            }
            for (range, slice) in mapping.mapped.pieces() {
                dedup.record(range, slice.clone(), write, &mut uses, piece_uses);
            }
        }
        self.proof = proof.clone();
        let current = Arc::new(Resolved {
            input: input.clone(),
            uses: uses.into(),
            holes: finalize_holes(holes, &super::empty_holes()),
            ssbo_dense,
        });
        work.product_builds = 1;
        shared.publish(key, &current, proof, device);
        self.current = Some(current.clone());
        self.rows = rows.finish(device);
        self.ranges = ranges.unwrap_or_default();
        Ok(current)
    }
}

/// Resolved window products shared by every stage site, keyed by the exact
/// declared window definition. A lend still requires the product's own
/// mapping proof at the consumer's cut; revoked or vacancy-filled products
/// are dropped at that observer. Shards follow mapping removals so dead
/// mapping owners are released without waiting for capacity eviction.
const SHARED_SHARDS: usize = 32;
const SHARED_SHARD_ENTRIES: usize = 192;

pub(in crate::graphics::guest_shaders::resident) struct SharedWindows {
    shards: [Mutex<Shard>; SHARED_SHARDS],
}

#[derive(Default)]
struct Shard {
    entries: FastMap<u64, SharedProduct>,
    tick: u64,
    swept: u64,
}

struct SharedProduct {
    resolved: Arc<Resolved>,
    proof: MappingProof,
    last_used: u64,
}

impl Default for SharedWindows {
    fn default() -> Self {
        Self {
            shards: std::array::from_fn(|_| Mutex::default()),
        }
    }
}

impl SharedWindows {
    fn key(input: &[roots::Window]) -> u64 {
        let mut hash = FastHash::default();
        hash.write_u64(input.len() as u64);
        for window in input {
            hash.write_u64(window.range.address);
            hash.write_u64(window.range.size);
            hash.write_u32(window.access);
            hash.write_u32(u32::from(window.ssbo_slot));
        }
        hash.finish()
    }

    fn shard(&self, key: u64) -> std::sync::MutexGuard<'_, Shard> {
        let index = (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 59) as usize % SHARED_SHARDS;
        self.shards[index]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lend(
        &self,
        key: u64,
        input: &Arc<[roots::Window]>,
        device: &Device,
    ) -> Option<(Arc<Resolved>, MappingProof)> {
        let mut evicted = None;
        let result = {
            let mut guard = self.shard(key);
            let shard = &mut *guard;
            shard.tick += 1;
            let tick = shard.tick;
            let product = shard.entries.get_mut(&key)?;
            let resolved = &product.resolved;
            if !(Arc::ptr_eq(&resolved.input, input) || resolved.input.as_ref() == input.as_ref()) {
                return None;
            }
            // A consumer admitted before this product's cut cannot use it, but
            // that says nothing about the product. Keep it for later consumers.
            if !product.proof.admitted_by(device) {
                return None;
            }
            if resolved
                .uses
                .iter()
                .next()
                .is_none_or(|usage| device.owns_physical(&usage.range))
                && product
                    .proof
                    .current(device, resolved.uses.iter(), &[], &resolved.holes)
            {
                product.last_used = tick;
                Some((resolved.clone(), product.proof.clone()))
            } else {
                evicted = shard.entries.remove(&key);
                None
            }
        };
        drop(evicted);
        result
    }

    fn publish(&self, key: u64, resolved: &Arc<Resolved>, proof: MappingProof, device: &Device) {
        let mut dropped: smallvec::SmallVec<[SharedProduct; 8]> = smallvec::SmallVec::new();
        {
            let mut guard = self.shard(key);
            let shard = &mut *guard;
            shard.tick += 1;
            let revision = device.mapping_revision();
            if shard.swept != revision {
                let mut dead_keys: smallvec::SmallVec<[u64; 16]> = smallvec::SmallVec::new();
                for (&k, product) in &shard.entries {
                    let live = product
                        .resolved
                        .uses
                        .iter()
                        .all(|usage| usage.range.mappings_current())
                        && product.resolved.holes.iter().all(nvn::MapVacancy::current);
                    if !live {
                        dead_keys.push(k);
                    }
                }
                for k in dead_keys {
                    if let Some(old) = shard.entries.remove(&k) {
                        dropped.push(old);
                    }
                }
                shard.swept = revision;
            }
            if shard.entries.len() >= SHARED_SHARD_ENTRIES && !shard.entries.contains_key(&key) {
                let mut ticks = [0u64; SHARED_SHARD_ENTRIES];
                let mut n = 0usize;
                for p in shard.entries.values() {
                    if n < ticks.len() {
                        ticks[n] = p.last_used;
                        n += 1;
                    }
                }
                if n > 0 {
                    let nth = (SHARED_SHARD_ENTRIES / 4).min(n - 1);
                    let (_, threshold, _) = ticks[..n].select_nth_unstable(nth);
                    let threshold = *threshold;
                    let mut evict_keys: smallvec::SmallVec<[u64; 64]> = smallvec::SmallVec::new();
                    for (&k, product) in &shard.entries {
                        if product.last_used <= threshold {
                            evict_keys.push(k);
                        }
                    }
                    for k in evict_keys {
                        if let Some(old) = shard.entries.remove(&k) {
                            dropped.push(old);
                        }
                    }
                }
            }
            if let Some(old) = shard.entries.insert(
                key,
                SharedProduct {
                    resolved: resolved.clone(),
                    proof,
                    last_used: shard.tick,
                },
            ) {
                dropped.push(old);
            }
        }
        drop(dropped);
    }
}

/// Bounded valid-`BindingSpan` cache (cap `MAX_CACHED_ROWS`), evicting revoked
/// spans first and oldest spans only when over capacity.
#[derive(Default)]
struct Rows {
    entries: Vec<Row>,
    tick: u64,
}
struct Row {
    binding: nvn::BindingSpan,
    last_used: u64,
    furthest: usize,
}

impl Rows {
    const fn new() -> Self {
        Self {
            entries: Vec::new(),
            tick: 0,
        }
    }

    fn begin(&mut self) {
        self.tick = self.tick.wrapping_add(1);
    }

    fn bind(&mut self, device: &Device, range: Range) -> Option<PhysicalSlice> {
        let requested_end = range.address.checked_add(range.size)?;
        if range.size == 0 {
            return None;
        }
        loop {
            let end = self
                .entries
                .partition_point(|row| row.binding.start() <= range.address);
            let index = self.entries.get(end.checked_sub(1)?)?.furthest;
            let row = &mut self.entries[index];
            if row.binding.end() < requested_end {
                return None;
            }
            if let Some(slice) = row.binding.bind(device, range.address, range.size) {
                row.last_used = self.tick;
                return Some(slice);
            }
            // Bounds already fit. This exact owner was revoked or absent at
            // the consumer's cut. Reopen it without walking unrelated spans.
            self.entries.remove(index);
            self.repair(index);
        }
    }

    fn bind_with_span(
        &mut self,
        device: &Device,
        range: Range,
    ) -> Option<(nvn::BindingSpan, PhysicalSlice)> {
        let requested_end = range.address.checked_add(range.size)?;
        if range.size == 0 {
            return None;
        }
        loop {
            let end = self
                .entries
                .partition_point(|row| row.binding.start() <= range.address);
            let index = self.entries.get(end.checked_sub(1)?)?.furthest;
            let row = &mut self.entries[index];
            if row.binding.end() < requested_end {
                return None;
            }
            if let Some(slice) = row.binding.bind(device, range.address, range.size) {
                row.last_used = self.tick;
                return Some((row.binding.clone(), slice));
            }
            self.entries.remove(index);
            self.repair(index);
        }
    }

    fn admit(&mut self, binding: nvn::BindingSpan) {
        let start = binding.start();
        let row = Row {
            binding,
            last_used: self.tick,
            furthest: 0,
        };
        let index = match self
            .entries
            .binary_search_by_key(&start, |row| row.binding.start())
        {
            Ok(index) => {
                self.entries[index] = row;
                index
            }
            Err(index) => {
                self.entries.insert(index, row);
                index
            }
        };
        self.repair(index);
    }

    // Overlapping affine runs can start inside a longer original run. Keep
    // the longest eligible end directly, without scanning earlier candidates.
    fn repair(&mut self, start: usize) {
        let mut furthest = if start == 0 {
            0
        } else {
            self.entries[start - 1].furthest
        };
        for index in start..self.entries.len() {
            if self.entries[index].binding.end() > self.entries[furthest].binding.end() {
                furthest = index;
            }
            self.entries[index].furthest = furthest;
        }
    }

    fn sweep_revoked(&mut self, device: &Device) {
        let before = self.entries.len();
        self.entries.retain(|row| row.binding.current(device));
        if self.entries.len() != before {
            self.repair(0);
        }
    }

    fn trim(&mut self, device: &Device) {
        if self.entries.len() > MAX_CACHED_ROWS {
            self.entries.retain(|row| row.binding.current(device));
            while self.entries.len() > MAX_CACHED_ROWS {
                let oldest = self
                    .entries
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, row)| row.last_used)
                    .map(|(i, _)| i)
                    .unwrap();
                self.entries.remove(oldest);
            }
            self.repair(0);
        }
    }

    fn finish(mut self, device: &Device) -> Self {
        self.trim(device);
        self
    }
}

/// Accumulate actual work with this metadata worker's preparation counters.
struct Work<'a> {
    device: &'a Device,
    product_lends: usize,
    product_builds: usize,
    row_loans: usize,
    coverage_queries: usize,
    exact_lends: usize,
    row_admissions: usize,
    piece_uses: usize,
}
impl<'a> Work<'a> {
    fn new(device: &'a Device) -> Self {
        Self {
            device,
            product_lends: 0,
            product_builds: 0,
            row_loans: 0,
            coverage_queries: 0,
            exact_lends: 0,
            row_admissions: 0,
            piece_uses: 0,
        }
    }
}
impl Drop for Work<'_> {
    fn drop(&mut self) {
        if platform::frame_trace::configured() {
            self.device.window_work([
                self.product_lends,
                self.product_builds,
                self.row_loans,
                self.coverage_queries,
                self.exact_lends,
                self.row_admissions,
                self.piece_uses,
                0,
            ]);
        }
    }
}
