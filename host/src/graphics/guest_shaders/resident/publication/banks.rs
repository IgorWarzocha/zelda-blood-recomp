//! Mapping products and private constant versions have independent invalidators.
use super::*;

/// Original artifact proof; unknown/indexed reads retain the whole bank.
pub(super) fn read_prefixes(uses: &[n::ConstantUse]) -> [usize; n::CBUF_COUNT] {
    let mut prefixes = [0; n::CBUF_COUNT];
    for used in uses {
        let Some(prefix) = prefixes.get_mut(usize::from(used.bank)) else {
            continue;
        };
        *prefix = (*prefix).max(if used.indexed || used.minimum_bytes == 0 {
            usize::MAX
        } else {
            used.minimum_bytes as usize
        });
    }
    prefixes
}

const SPAN_CACHE_LEN: usize = 8;
const THREAD_SPAN_CACHE_LEN: usize = 64;
const THREAD_QUALIFIED_MEMO_SETS: usize = 256;
const THREAD_QUALIFIED_MEMO_WAYS: usize = 4;
const THREAD_QUALIFIED_MEMO_LEN: usize = THREAD_QUALIFIED_MEMO_SETS * THREAD_QUALIFIED_MEMO_WAYS;
const MAPPED_CACHE_LEN: usize = 16;

const EMPTY_SPAN_BOUND: (u64, u64) = (u64::MAX, 0);

struct ThreadSpanEntry {
    span: nvn::BindingSpan,
    /// Cached `(phys_address - guest_address) & 3 == 0` proof for this span so
    /// `user_banks_qualified` verifies liveness via `span.current(device)`
    /// without cloning and immediately dropping a `PhysicalSlice` (`Arc<Buffer>` + `Arc<Mapping>`).
    base_aligned_4: Option<bool>,
    checked_page_table: u64,
    checked_cut: (u64, u64),
    checked_revision: u64,
}

#[derive(Clone)]
struct QualifiedBanksMemo {
    banks: std::sync::Weak<Banks>,
    extents_ptr: usize,
    extents_len: usize,
    page_table: u64,
    cut: (u64, u64),
    revision: u64,
    mask: u32,
}

#[inline]
fn qualified_memo_tag(banks_ptr: usize, extents_ptr: usize) -> u64 {
    let mut h = (banks_ptr as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    h ^= (extents_ptr as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    (h ^ (h >> 32)).max(1)
}

pub(super) struct ThreadSpans {
    /// Inline L1-hot MRU memo checked before probing the 8 KB `memo_tags` table.
    last_memo: Option<QualifiedBanksMemo>,
    /// Compact L1-hot `(start, end)` bounds parallel to `spans` (`EMPTY_SPAN_BOUND`
    /// when empty) so span scans never chase `Arc` pointers inside `BindingSpan`.
    bounds: [(u64, u64); THREAD_SPAN_CACHE_LEN],
    spans: [Option<ThreadSpanEntry>; THREAD_SPAN_CACHE_LEN],
    len: usize,
    /// Compact L1-hot 8 KB SoA tag array parallel to `qualified_memo` (`0` = empty).
    memo_tags: Vec<u64>,
    qualified_memo: Vec<Option<QualifiedBanksMemo>>,
}

impl ThreadSpans {
    pub(super) const fn new() -> Self {
        Self {
            last_memo: None,
            bounds: [EMPTY_SPAN_BOUND; THREAD_SPAN_CACHE_LEN],
            spans: [const { None }; THREAD_SPAN_CACHE_LEN],
            len: 0,
            memo_tags: Vec::new(),
            qualified_memo: Vec::new(),
        }
    }

    pub(super) fn clear(&mut self) {
        self.last_memo = None;
        for i in 0..self.len {
            self.bounds[i] = EMPTY_SPAN_BOUND;
            self.spans[i] = None;
        }
        self.len = 0;
        self.memo_tags.fill(0);
        for slot in &mut self.qualified_memo {
            *slot = None;
        }
    }

    #[inline]
    fn ensure_memo(&mut self) {
        if self.qualified_memo.is_empty() {
            self.memo_tags.resize(THREAD_QUALIFIED_MEMO_LEN, 0);
            self.qualified_memo
                .resize_with(THREAD_QUALIFIED_MEMO_LEN, || None);
        }
    }

    #[inline]
    fn promote(&mut self, i: usize) {
        if i == 0 {
            return;
        }
        if i <= 7 {
            self.bounds[..=i].rotate_right(1);
            self.spans[..=i].rotate_right(1);
        } else {
            self.bounds.swap(7, i);
            self.spans.swap(7, i);
            self.bounds[..=7].rotate_right(1);
            self.spans[..=7].rotate_right(1);
        }
    }

    fn compact_tail(&mut self) {
        while self.len > 0 && self.spans[self.len - 1].is_none() {
            self.len -= 1;
        }
    }

    pub(super) fn remember(&mut self, span: nvn::BindingSpan) {
        let start = span.start();
        let end = span.end();
        let fresh = ThreadSpanEntry {
            span,
            base_aligned_4: None,
            checked_page_table: 0,
            checked_cut: (0, u64::MAX),
            checked_revision: u64::MAX,
        };
        let len = self.len;
        if let Some(pos) = self.bounds[..len]
            .iter()
            .position(|&(s, e)| s == start && e == end)
        {
            self.bounds[pos] = (start, end);
            self.spans[pos] = Some(fresh);
            self.promote(pos);
            return;
        }
        if let Some(empty) = self.spans[..len].iter().position(Option::is_none) {
            self.bounds[empty] = (start, end);
            self.spans[empty] = Some(fresh);
            self.promote(empty);
            return;
        }
        if len < THREAD_SPAN_CACHE_LEN {
            self.bounds[len] = (start, end);
            self.spans[len] = Some(fresh);
            self.len = len + 1;
            self.promote(len);
            return;
        }
        self.bounds.rotate_right(1);
        self.spans.rotate_right(1);
        self.bounds[0] = (start, end);
        self.spans[0] = Some(fresh);
    }

    pub(super) fn bind(
        &mut self,
        device: &Device,
        range: Range,
    ) -> Option<(nvn::BindingSpan, PhysicalSlice)> {
        let end = range.address.checked_add(range.size)?;
        let len = self.len;
        for i in 0..len {
            let (start, bound_end) = self.bounds[i];
            if range.address < start || end > bound_end {
                continue;
            }
            let entry = self.spans[i].as_mut().unwrap();
            if let Some(slice) = entry.span.bind(device, range.address, range.size) {
                if entry.base_aligned_4.is_none() {
                    entry.base_aligned_4 =
                        Some(slice.address().wrapping_sub(range.address) & 3 == 0);
                }
                let cloned = entry.span.clone();
                self.promote(i);
                return Some((cloned, slice));
            }
            self.bounds[i] = EMPTY_SPAN_BOUND;
            self.spans[i] = None;
            if i + 1 == self.len {
                self.compact_tail();
            }
        }
        None
    }

    fn insert_memo(&mut self, memo_base: usize, tag: u64, fresh: QualifiedBanksMemo) {
        self.last_memo = Some(fresh.clone());
        self.ensure_memo();
        for way in 0..THREAD_QUALIFIED_MEMO_WAYS {
            let idx = memo_base + way;
            if self.memo_tags[idx] == 0
                || self.qualified_memo[idx]
                    .as_ref()
                    .is_none_or(|m| m.banks.strong_count() == 0)
            {
                self.memo_tags[idx] = tag;
                self.qualified_memo[idx] = Some(fresh);
                if way != 0 {
                    self.memo_tags.swap(memo_base, idx);
                    self.qualified_memo.swap(memo_base, idx);
                }
                return;
            }
        }
        self.memo_tags[memo_base..memo_base + THREAD_QUALIFIED_MEMO_WAYS].rotate_right(1);
        self.qualified_memo[memo_base..memo_base + THREAD_QUALIFIED_MEMO_WAYS].rotate_right(1);
        self.memo_tags[memo_base] = tag;
        self.qualified_memo[memo_base] = Some(fresh);
    }
}

#[inline]
fn qualified_memo_set(banks_ptr: usize, extents_ptr: usize) -> usize {
    let mut h = (banks_ptr as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    h ^= (extents_ptr as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    (((h ^ (h >> 32)) as usize) & (THREAD_QUALIFIED_MEMO_SETS - 1)) * THREAD_QUALIFIED_MEMO_WAYS
}

/// Return the bitmask of statically accessed user constant banks (`C3..user_cbuf_end`)
/// backed by a dense, 4-byte-aligned mapping covering at least `min_bytes`.
/// Batches all guest-bank lookups into one `THREAD_PUBLICATION` span borrow per draw and
/// memoizes the resulting mask per `(Arc<Banks>, extents, page_table, cut, revision)`.
pub(in crate::graphics::guest_shaders) fn user_banks_qualified(
    banks: &Arc<Banks>,
    extents: &[(u8, u32)],
    device: &mut Device,
) -> u32 {
    if extents.is_empty() {
        return 0;
    }
    let banks_ptr = Arc::as_ptr(banks);
    let extents_ptr = extents.as_ptr() as usize;
    let extents_len = extents.len();
    let page_table = device.page_table_bda();
    let cut = device.mapping_cut();
    let revision = device.mapping_revision();
    let memo_base = qualified_memo_set(banks_ptr as usize, extents_ptr);
    let memo_tag = qualified_memo_tag(banks_ptr as usize, extents_ptr);
    let mut mask = 0u32;
    let mut misses: smallvec::SmallVec<[(u8, Range, u64); 8]> = smallvec::SmallVec::new();
    let memo_hit = super::with_thread_spans_for_device(device, |cache| {
        if let Some(m) = &cache.last_memo
            && m.banks.as_ptr() == banks_ptr
            && m.extents_ptr == extents_ptr
            && m.extents_len == extents_len
            && m.page_table == page_table
            && m.cut == cut
            && m.revision == revision
        {
            return Some(m.mask);
        }
        if !cache.memo_tags.is_empty() {
            for way in 0..THREAD_QUALIFIED_MEMO_WAYS {
                let idx = memo_base + way;
                if cache.memo_tags[idx] != memo_tag {
                    continue;
                }
                if let Some(m) = &cache.qualified_memo[idx]
                    && m.banks.as_ptr() == banks_ptr
                    && m.extents_ptr == extents_ptr
                    && m.extents_len == extents_len
                    && m.page_table == page_table
                    && m.cut == cut
                    && m.revision == revision
                {
                    let hit = m.mask;
                    cache.last_memo = Some(m.clone());
                    if way != 0 {
                        cache.memo_tags.swap(memo_base, idx);
                        cache.qualified_memo.swap(memo_base, idx);
                    }
                    return Some(hit);
                }
            }
        }
        for &(slot, min_bytes) in extents {
            let min = u64::from(min_bytes);
            match &banks.banks[usize::from(slot)] {
                Bank::Guest(range) => {
                    if range.size < min || !range.address.is_multiple_of(4) {
                        continue;
                    }
                    let Some(end) = range.address.checked_add(range.size) else {
                        continue;
                    };
                    let mut found = None;
                    let len = cache.len;
                    for i in 0..len {
                        let (start, bound_end) = cache.bounds[i];
                        if range.address < start || end > bound_end {
                            continue;
                        }
                        let entry = cache.spans[i].as_mut().unwrap();
                        if let Some(aligned) = entry.base_aligned_4 {
                            let current = (entry.checked_revision == revision
                                && entry.checked_page_table == page_table
                                && entry.checked_cut.0 == cut.0
                                && entry.checked_cut.1 <= cut.1)
                                || if entry.span.current(device) {
                                    entry.checked_page_table = page_table;
                                    entry.checked_cut = cut;
                                    entry.checked_revision = revision;
                                    true
                                } else {
                                    false
                                };
                            if current {
                                cache.promote(i);
                                found = Some(aligned);
                                break;
                            }
                        } else if let Some(slice) =
                            entry.span.bind(device, range.address, range.size)
                        {
                            let base_aligned = slice.address().wrapping_sub(range.address) & 3 == 0;
                            entry.base_aligned_4 = Some(base_aligned);
                            entry.checked_page_table = page_table;
                            entry.checked_cut = cut;
                            entry.checked_revision = revision;
                            let ok = slice.size() >= min && slice.address().is_multiple_of(4);
                            cache.promote(i);
                            found = Some(ok);
                            break;
                        }
                        cache.bounds[i] = EMPTY_SPAN_BOUND;
                        cache.spans[i] = None;
                        if i + 1 == cache.len {
                            cache.compact_tail();
                        }
                    }
                    match found {
                        Some(true) => mask |= 1u32 << slot,
                        Some(false) => {}
                        None => misses.push((slot, *range, min)),
                    }
                }
                Bank::Bytes(payload) => {
                    if payload.len() >= min_bytes as usize {
                        mask |= 1u32 << slot;
                    }
                }
                Bank::Source { len, .. } => {
                    if *len >= min_bytes as usize {
                        mask |= 1u32 << slot;
                    }
                }
                Bank::Empty => {}
            }
        }
        if misses.is_empty() {
            cache.insert_memo(
                memo_base,
                memo_tag,
                QualifiedBanksMemo {
                    banks: Arc::downgrade(banks),
                    extents_ptr,
                    extents_len,
                    page_table,
                    cut,
                    revision,
                    mask,
                },
            );
        }
        None
    });
    if let Some(hit) = memo_hit {
        return hit;
    }
    if !misses.is_empty() {
        let mut holes = Vec::new();
        let mut discovered: smallvec::SmallVec<[nvn::BindingSpan; 4]> = smallvec::SmallVec::new();
        for (slot, range, min) in misses {
            holes.clear();
            if let Ok(nvn::BindingCoverage::Dense((guest, slice))) =
                device.binding_coverage(range.address, range.size, &mut holes)
                && holes.is_empty()
                && guest == range.address
                && slice.size() >= min
                && slice.address().is_multiple_of(4)
            {
                if let Some(span) = slice.binding_span() {
                    discovered.push(span);
                }
                mask |= 1u32 << slot;
            }
        }
        super::with_thread_spans_for_device(device, |cache| {
            for span in discovered {
                cache.remember(span);
            }
            cache.insert_memo(
                memo_base,
                memo_tag,
                QualifiedBanksMemo {
                    banks: Arc::downgrade(banks),
                    extents_ptr,
                    extents_len,
                    page_table,
                    cut,
                    revision,
                    mask,
                },
            );
        });
    }
    mask
}

/// Build `PhysicalInputs` for a dynamic `Bank::Guest(Range)` slice directly
/// (cached by the caller inside `THREAD_PUBLICATION.guest_banks`).
pub(super) fn build_dynamic_guest_inputs(
    slice: &PhysicalSlice,
    native_prefix: usize,
    fixed_reads: Option<&Arc<[std::ops::Range<u32>]>>,
) -> Result<nvn::PhysicalInputs, BootFault> {
    let sparse = native_prefix != 0 && fixed_reads.is_some_and(|ranges| !ranges.is_empty());
    let mut uses = if sparse {
        nvn::PhysicalInputs::from_single_slice_reads(
            slice,
            fixed_reads.unwrap(),
            nvn::PhysicalReadRole::Uniform,
        )
        .map_err(fault)?
    } else {
        nvn::PhysicalInputs::default()
    };
    if uses.is_empty() {
        let bytes = if native_prefix != 0 {
            slice.size().min(native_prefix as u64)
        } else {
            slice.size()
        };
        uses = nvn::PhysicalInputs::single(uniform_read(slice, 0, bytes)?);
    }
    Ok(uses)
}

#[derive(Default)]
pub(super) struct Binding {
    mapped: Vec<Mapped>,
    private: nvn::DataPublication,
    spans: [Option<nvn::BindingSpan>; SPAN_CACHE_LEN],
}

pub(super) struct Mapped {
    input: Bank,
    slice: Option<PhysicalSlice>,
    span: Option<nvn::BindingSpan>,
    read_plan: Option<(bool, usize, bool)>,
    reads: nvn::PhysicalInputs,
    constant: n::ConstantBank,
    holes: Vec<nvn::MapVacancy>,
    proof: MappingProof,
}
pub(super) struct PrivateSpec {
    pub slot: u8,
    pub native_prefix: usize,
    pub fixed: Option<Arc<[std::ops::Range<u32>]>>,
    pub ignored: [u32; 3],
}
pub(super) struct GuestSpanSpec {
    pub slot: u8,
    pub span: nvn::BindingSpan,
    pub native_prefix: usize,
    pub fixed: Option<Arc<[std::ops::Range<u32>]>>,
}
pub(super) struct Bound<'a> {
    pub constant: n::ConstantBank,
    pub uses: nvn::PhysicalInputs,
    pub private_slice: Option<PhysicalSlice>,
    pub holes: &'a [nvn::MapVacancy],
    pub indirect: Option<PhysicalSlice>,
    pub private_spec: Option<PrivateSpec>,
    pub guest_span: Option<nvn::BindingSpan>,
}
impl Default for Bound<'_> {
    fn default() -> Self {
        Self {
            constant: n::ConstantBank::default(),
            uses: Default::default(),
            private_slice: None,
            holes: &[],
            indirect: None,
            private_spec: None,
            guest_span: None,
        }
    }
}
impl Binding {
    pub fn invalidate_reads(&mut self) {
        for mapped in &mut self.mapped {
            mapped.read_plan = None;
            mapped.reads = Default::default();
        }
    }

    fn bind_cached_span(&mut self, device: &Device, range: Range) -> Option<PhysicalSlice> {
        let end = range.address.checked_add(range.size)?;
        for i in 0..SPAN_CACHE_LEN {
            let matches = self.spans[i]
                .as_ref()
                .is_some_and(|span| range.address >= span.start() && end <= span.end());
            if !matches {
                continue;
            }
            if let Some(slice) =
                self.spans[i]
                    .as_ref()
                    .unwrap()
                    .bind(device, range.address, range.size)
            {
                if i > 0 {
                    self.spans[..=i].rotate_right(1);
                }
                return Some(slice);
            }
            // Bounds fit, so this span was revoked or absent at this cut.
            self.spans[i] = None;
        }
        None
    }

    fn cache_span(&mut self, span: nvn::BindingSpan) {
        let start = span.start();
        let end = span.end();
        if let Some(pos) = self.spans.iter().position(|entry| {
            entry
                .as_ref()
                .is_some_and(|s| s.start() == start && s.end() == end)
        }) {
            self.spans[pos] = Some(span);
            if pos > 0 {
                self.spans[..=pos].rotate_right(1);
            }
            return;
        }
        if let Some(empty) = self.spans.iter().position(Option::is_none) {
            self.spans[empty] = Some(span);
            if empty > 0 {
                self.spans[..=empty].rotate_right(1);
            }
            return;
        }
        self.spans.rotate_right(1);
        self.spans[0] = Some(span);
    }

    pub fn bind(
        &mut self,
        slot: usize,
        input: &PacketInputs<'_>,
        cache: &NativeCache,
        device: &mut Device,
        extra_consumer: bool,
        native_prefix: usize,
        fixed_reads: Option<&Arc<[std::ops::Range<u32>]>>,
        compute_group_reads: Option<u8>,
        physical_driver_patch: Option<(u64, u64)>,
    ) -> Result<Bound<'_>, BootFault> {
        let bank = &input.operands.banks.banks[slot];
        if !extra_consumer
            && native_prefix == 0
            && matches!(bank, Bank::Bytes(_))
            && !(slot == 0 && physical_driver_patch.is_some())
        {
            return Ok(Bound::default());
        }
        if let Bank::Bytes(bytes) = bank {
            if bytes.len() == 0 {
                return Ok(Bound::default());
            }
            if slot == 0
                && let Some((offset, size)) = physical_driver_patch
            {
                let bytes = bytes.dense();
                let slice = if input.artifact.stage == n::Stage::Compute {
                    device.private_data(&bytes)
                } else {
                    device.draw_operand_data(&bytes)
                }
                .map_err(fault)?;
                let indirect = Some(slice.slice(offset, size).map_err(fault)?);
                // Compute's argument copy publishes this private bank before
                // its consumer. The shader cannot write or guest-alias it.
                // Keep the slice writable so copy/read hazards remain tracked.
                let constant =
                    if input.artifact.stage == n::Stage::Compute && (offset, size) == (4, 12) {
                        immutable_constant(slice.address(), slice.size())?
                    } else {
                        constant(slice.address(), slice.size())?
                    };
                return Ok(Bound {
                    constant,
                    uses: nvn::PhysicalInputs::single(PhysicalUse {
                        range: slice,
                        write: false,
                        read_role: nvn::PhysicalReadRole::Uniform,
                    }),
                    indirect,
                    ..Bound::default()
                });
            }
            let prefix = if extra_consumer {
                bytes.len()
            } else {
                native_prefix.min(bytes.len()).next_multiple_of(4)
            };
            let mut ignored = [u32::MAX; 3];
            if slot == 0 && !extra_consumer {
                if input.omits_first_instance() {
                    ignored[0] = 0x644;
                } else if input.artifact.stage == n::Stage::Compute
                    && let Some(mask) = compute_group_reads
                {
                    for (axis, at) in ignored.iter_mut().enumerate() {
                        if mask & (1 << axis) == 0 {
                            *at = 4 + axis as u32 * 4;
                        }
                    }
                }
            }
            let fixed = if extra_consumer { None } else { fixed_reads };
            let slice = bytes
                .publish(&mut self.private, device, prefix, fixed, ignored)
                .map_err(fault)?;
            return Ok(Bound {
                constant: immutable_constant(slice.address(), slice.size())?,
                private_slice: Some(slice),
                private_spec: Some(PrivateSpec {
                    slot: slot as u8,
                    native_prefix,
                    fixed: fixed.cloned(),
                    ignored,
                }),
                ..Bound::default()
            });
        }
        let mut hit_idx = None;
        let mut stale_idx = None;
        for (idx, mapped) in self.mapped.iter_mut().enumerate() {
            if mapped.input.same_owner(bank) {
                if mapped.proof.current_with(device, &mapped.holes, || {
                    mapped
                        .slice
                        .as_ref()
                        .is_none_or(PhysicalSlice::mappings_current)
                }) {
                    hit_idx = Some(idx);
                } else {
                    stale_idx = Some(idx);
                }
                break;
            }
        }
        if let Some(idx) = stale_idx {
            self.mapped.remove(idx);
        }
        if let Some(idx) = hit_idx {
            if idx != 0 {
                self.mapped[..=idx].rotate_right(1);
            }
        } else {
            let proof = MappingProof::capture(device);
            let mut holes = Vec::new();
            let mut found_span = None;
            let slice = match bank {
                Bank::Empty => None,
                Bank::Guest(range) if range.address == 0 || range.size == 0 => None,
                Bank::Guest(range) => {
                    if let Some((span, slice)) =
                        super::with_thread_spans(|spans| spans.bind(device, *range))
                    {
                        found_span = Some(span);
                        Some(slice)
                    } else if let Some(slice) = self.bind_cached_span(device, *range) {
                        found_span = slice.binding_span();
                        if let Some(span) = &found_span {
                            super::with_thread_spans(|spans| spans.remember(span.clone()));
                        }
                        Some(slice)
                    } else {
                        let slice = constants::binding(device, slot, *range, &mut holes)?;
                        if holes.is_empty()
                            && let Some(span) = slice.as_ref().and_then(PhysicalSlice::binding_span)
                        {
                            found_span = Some(span.clone());
                            super::with_thread_spans(|spans| spans.remember(span.clone()));
                            self.cache_span(span);
                        }
                        slice
                    }
                }
                Bank::Source { offset, len } => {
                    Some(cache.constant(input.source, *offset, *len, device)?)
                }
                Bank::Bytes(_) => unreachable!(),
            };
            let constant = if let Some(slice) = &slice {
                if matches!(bank, Bank::Source { .. }) {
                    immutable_constant(slice.address(), slice.size())?
                } else {
                    constant(slice.address(), slice.size())?
                }
            } else {
                n::ConstantBank::default()
            };
            if self.mapped.len() >= MAPPED_CACHE_LEN {
                self.mapped.pop();
            }
            self.mapped.insert(
                0,
                Mapped {
                    input: bank.clone(),
                    slice,
                    span: found_span,
                    read_plan: None,
                    reads: Default::default(),
                    constant,
                    holes,
                    proof,
                },
            );
        }
        let mapped = &mut self.mapped[0];
        // Only the read footprint changes with executable or diagnostics.
        // Declared bounds and the full original mapping remain with the bank.
        if let Some(slice) = &mapped.slice {
            if !device.owns_physical(slice) {
                return Err(fault(nvn::Error::WrongDevice));
            }
            let sparse = matches!(bank, Bank::Guest(_))
                && !extra_consumer
                && native_prefix != 0
                && fixed_reads.is_some_and(|ranges| !ranges.is_empty());
            // The stage's Facts mutation already revokes source-owned fixed
            // ranges. Only the current invocation's projection remains here.
            let key = (extra_consumer, native_prefix, sparse);
            if mapped.read_plan != Some(key) {
                let mut uses = if sparse {
                    nvn::PhysicalInputs::from_single_slice_reads(
                        slice,
                        fixed_reads.unwrap(),
                        nvn::PhysicalReadRole::Uniform,
                    )
                    .map_err(fault)?
                } else {
                    nvn::PhysicalInputs::default()
                };
                if uses.is_empty() {
                    let bytes = if matches!(bank, Bank::Guest(_))
                        && !extra_consumer
                        && native_prefix != 0
                    {
                        slice.size().min(native_prefix as u64)
                    } else {
                        slice.size()
                    };
                    uses = nvn::PhysicalInputs::single(uniform_read(slice, 0, bytes)?);
                }
                mapped.reads = uses;
                mapped.read_plan = Some(key);
            }
        }

        Ok(Bound {
            constant: mapped.constant,
            uses: mapped.reads.clone(),
            private_slice: None,
            holes: &mapped.holes,
            indirect: None,
            private_spec: None,
            guest_span: mapped.span.clone(),
        })
    }
}

fn uniform_read(slice: &PhysicalSlice, start: u64, end: u64) -> Result<PhysicalUse, BootFault> {
    let range = if start == 0 && end == slice.size() {
        slice.clone()
    } else {
        slice.slice(start, end - start).map_err(fault)?
    };
    Ok(PhysicalUse {
        range,
        write: false,
        read_role: nvn::PhysicalReadRole::Uniform,
    })
}

pub(super) fn immutable_constant(address: u64, bytes: u64) -> Result<n::ConstantBank, BootFault> {
    let mut bank = constant(address, bytes)?;
    bank.flags |= n::CBUF_IMMUTABLE;
    Ok(bank)
}
