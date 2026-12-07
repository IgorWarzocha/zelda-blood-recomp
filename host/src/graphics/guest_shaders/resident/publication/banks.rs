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
const THREAD_QUALIFIED_MEMO_SETS: usize = 64;
const THREAD_QUALIFIED_MEMO_WAYS: usize = 2;
const THREAD_QUALIFIED_MEMO_LEN: usize = THREAD_QUALIFIED_MEMO_SETS * THREAD_QUALIFIED_MEMO_WAYS;
const THREAD_GUEST_INPUTS_SETS: usize = 1024;
const THREAD_GUEST_INPUTS_WAYS: usize = 4;
const THREAD_GUEST_INPUTS_LEN: usize = THREAD_GUEST_INPUTS_SETS * THREAD_GUEST_INPUTS_WAYS;
const MAPPED_CACHE_LEN: usize = 16;

struct ThreadSpanEntry {
    span: nvn::BindingSpan,
    /// Cached `(phys_address - guest_address) & 3 == 0` proof for this span so
    /// `user_banks_qualified` verifies liveness via `span.current(device)`
    /// without cloning and immediately dropping a `PhysicalSlice` (`Arc<Buffer>` + `Arc<Mapping>`).
    base_aligned_4: Option<bool>,
}

struct QualifiedBanksMemo {
    banks: std::sync::Weak<Banks>,
    extents_ptr: usize,
    extents_len: usize,
    page_table: u64,
    cut: (u64, u64),
    revision: u64,
    mask: u32,
}

struct ThreadGuestInputsEntry {
    span_start: u64,
    span_end: u64,
    range: Range,
    native_prefix: usize,
    fixed_ptr: usize,
    fixed_len: usize,
    slice_address: u64,
    slice_size: u64,
    checked_revision: u64,
    uses: nvn::PhysicalInputs,
}

struct ThreadSpans {
    spans: [Option<ThreadSpanEntry>; THREAD_SPAN_CACHE_LEN],
    len: usize,
    qualified_memo: Vec<Option<QualifiedBanksMemo>>,
}

impl ThreadSpans {
    const fn new() -> Self {
        Self {
            spans: [const { None }; THREAD_SPAN_CACHE_LEN],
            len: 0,
            qualified_memo: Vec::new(),
        }
    }

    #[inline]
    fn ensure_memo(&mut self) {
        if self.qualified_memo.is_empty() {
            self.qualified_memo
                .resize_with(THREAD_QUALIFIED_MEMO_LEN, || None);
        }
    }

    #[inline]
    fn promote(&mut self, i: usize) {
        if i == 0 {
            return;
        }
        if i <= 3 {
            self.spans[..=i].rotate_right(1);
        } else {
            self.spans.swap(0, i);
        }
    }

    fn compact_tail(&mut self) {
        while self.len > 0 && self.spans[self.len - 1].is_none() {
            self.len -= 1;
        }
    }
}

struct ThreadGuestInputs {
    rev: u64,
    populated: bool,
    entries: Vec<Option<ThreadGuestInputsEntry>>,
}

impl ThreadGuestInputs {
    const fn new() -> Self {
        Self {
            rev: 0,
            populated: false,
            entries: Vec::new(),
        }
    }

    #[inline]
    fn ensure_init(&mut self) {
        if self.entries.is_empty() {
            self.entries.resize_with(THREAD_GUEST_INPUTS_LEN, || None);
        }
    }
}

thread_local! {
    static THREAD_SPANS: std::cell::RefCell<ThreadSpans> =
        const { std::cell::RefCell::new(ThreadSpans::new()) };
    static THREAD_GUEST_INPUTS: std::cell::RefCell<ThreadGuestInputs> =
        const { std::cell::RefCell::new(ThreadGuestInputs::new()) };
}

#[inline]
fn qualified_memo_set(banks_ptr: usize, extents_ptr: usize) -> usize {
    let mut h = (banks_ptr as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    h ^= (extents_ptr as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    (((h ^ (h >> 32)) as usize) & (THREAD_QUALIFIED_MEMO_SETS - 1)) * THREAD_QUALIFIED_MEMO_WAYS
}

pub(super) fn remember_thread_span(span: nvn::BindingSpan) {
    let start = span.start();
    let end = span.end();
    let fresh = ThreadSpanEntry {
        span,
        base_aligned_4: None,
    };
    THREAD_SPANS.with(|cell| {
        let mut cache = cell.borrow_mut();
        let len = cache.len;
        if let Some(pos) = cache.spans[..len].iter().position(|entry| {
            entry
                .as_ref()
                .is_some_and(|e| e.span.start() == start && e.span.end() == end)
        }) {
            cache.spans[pos] = Some(fresh);
            cache.promote(pos);
            return;
        }
        if let Some(empty) = cache.spans[..len].iter().position(Option::is_none) {
            cache.spans[empty] = Some(fresh);
            cache.promote(empty);
            return;
        }
        if len < THREAD_SPAN_CACHE_LEN {
            cache.spans[len] = Some(fresh);
            cache.len = len + 1;
            cache.promote(len);
            return;
        }
        cache.spans.rotate_right(1);
        cache.spans[0] = Some(fresh);
    });
}

fn check_thread_span(device: &Device, range: Range, min_bytes: u64) -> Option<bool> {
    let end = range.address.checked_add(range.size)?;
    THREAD_SPANS.with(|cell| {
        let mut cache = cell.borrow_mut();
        let len = cache.len;
        for i in 0..len {
            let matches = cache.spans[i]
                .as_ref()
                .is_some_and(|e| range.address >= e.span.start() && end <= e.span.end());
            if !matches {
                continue;
            }
            let entry = cache.spans[i].as_mut().unwrap();
            if let Some(aligned) = entry.base_aligned_4 {
                if entry.span.current(device) {
                    let ok = range.size >= min_bytes && aligned && range.address.is_multiple_of(4);
                    cache.promote(i);
                    return Some(ok);
                }
            } else if let Some(slice) = entry.span.bind(device, range.address, range.size) {
                let base_aligned = slice.address().wrapping_sub(range.address) & 3 == 0;
                entry.base_aligned_4 = Some(base_aligned);
                let ok = slice.size() >= min_bytes && slice.address().is_multiple_of(4);
                cache.promote(i);
                return Some(ok);
            }
            cache.spans[i] = None;
            if i + 1 == cache.len {
                cache.compact_tail();
            }
        }
        None
    })
}

/// Return the bitmask of statically accessed user constant banks (`C3..user_cbuf_end`)
/// backed by a dense, 4-byte-aligned mapping covering at least `min_bytes`.
/// Batches all guest-bank lookups into one thread-local span borrow per draw and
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
    let mut mask = 0u32;
    let mut misses: smallvec::SmallVec<[(u8, Range, u64); 8]> = smallvec::SmallVec::new();
    let memo_hit = THREAD_SPANS.with(|cell| {
        let mut cache = cell.borrow_mut();
        if !cache.qualified_memo.is_empty() {
            for way in 0..THREAD_QUALIFIED_MEMO_WAYS {
                let idx = memo_base + way;
                if let Some(m) = &cache.qualified_memo[idx]
                    && m.banks.as_ptr() == banks_ptr
                    && m.extents_ptr == extents_ptr
                    && m.extents_len == extents_len
                    && m.page_table == page_table
                    && m.cut == cut
                    && m.revision == revision
                {
                    let hit = m.mask;
                    if way != 0 {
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
                        let matches = cache.spans[i].as_ref().is_some_and(|e| {
                            range.address >= e.span.start() && end <= e.span.end()
                        });
                        if !matches {
                            continue;
                        }
                        let entry = cache.spans[i].as_mut().unwrap();
                        if let Some(aligned) = entry.base_aligned_4 {
                            if entry.span.current(device) {
                                cache.promote(i);
                                found = Some(aligned);
                                break;
                            }
                        } else if let Some(slice) =
                            entry.span.bind(device, range.address, range.size)
                        {
                            let base_aligned = slice.address().wrapping_sub(range.address) & 3 == 0;
                            entry.base_aligned_4 = Some(base_aligned);
                            let ok = slice.size() >= min && slice.address().is_multiple_of(4);
                            cache.promote(i);
                            found = Some(ok);
                            break;
                        }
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
            cache.ensure_memo();
            let fresh = QualifiedBanksMemo {
                banks: Arc::downgrade(banks),
                extents_ptr,
                extents_len,
                page_table,
                cut,
                revision,
                mask,
            };
            if cache.qualified_memo[memo_base]
                .as_ref()
                .is_none_or(|m| m.banks.strong_count() == 0)
            {
                cache.qualified_memo[memo_base] = Some(fresh);
            } else {
                let prev = cache.qualified_memo[memo_base].replace(fresh);
                cache.qualified_memo[memo_base + 1] = prev;
            }
        }
        None
    });
    if let Some(hit) = memo_hit {
        return hit;
    }
    if !misses.is_empty() {
        let mut holes = Vec::new();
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
                    remember_thread_span(span);
                }
                mask |= 1u32 << slot;
            }
        }
        THREAD_SPANS.with(|cell| {
            let mut cache = cell.borrow_mut();
            cache.ensure_memo();
            let fresh = QualifiedBanksMemo {
                banks: Arc::downgrade(banks),
                extents_ptr,
                extents_len,
                page_table,
                cut,
                revision,
                mask,
            };
            if cache.qualified_memo[memo_base]
                .as_ref()
                .is_none_or(|m| m.banks.strong_count() == 0)
            {
                cache.qualified_memo[memo_base] = Some(fresh);
            } else {
                let prev = cache.qualified_memo[memo_base].replace(fresh);
                cache.qualified_memo[memo_base + 1] = prev;
            }
        });
    }
    mask
}

pub(super) fn bind_thread_span(
    device: &Device,
    range: Range,
) -> Option<(nvn::BindingSpan, PhysicalSlice)> {
    let end = range.address.checked_add(range.size)?;
    THREAD_SPANS.with(|cell| {
        let mut cache = cell.borrow_mut();
        let len = cache.len;
        for i in 0..len {
            let matches = cache.spans[i]
                .as_ref()
                .is_some_and(|e| range.address >= e.span.start() && end <= e.span.end());
            if !matches {
                continue;
            }
            let entry = cache.spans[i].as_mut().unwrap();
            if let Some(slice) = entry.span.bind(device, range.address, range.size) {
                if entry.base_aligned_4.is_none() {
                    entry.base_aligned_4 =
                        Some(slice.address().wrapping_sub(range.address) & 3 == 0);
                }
                let cloned = entry.span.clone();
                cache.promote(i);
                return Some((cloned, slice));
            }
            cache.spans[i] = None;
            if i + 1 == cache.len {
                cache.compact_tail();
            }
        }
        None
    })
}

/// Materialize `PhysicalInputs` for a dynamic `Bank::Guest(Range)` bound via `BindingSpan`.
/// Uses a 256-set x 4-way thread-local table keyed by `(address, size, fixed_reads, prefix)`
/// so multiple shaders sharing a global UBO never conflict-thrash on the same bucket.
pub(super) fn dynamic_guest_inputs(
    mapping_revision: u64,
    span: &nvn::BindingSpan,
    slice: &PhysicalSlice,
    range: Range,
    native_prefix: usize,
    fixed_reads: Option<&Arc<[std::ops::Range<u32>]>>,
) -> Result<nvn::PhysicalInputs, BootFault> {
    let span_start = span.start();
    let span_end = span.end();
    let (fixed_ptr, fixed_len) =
        fixed_reads.map_or((0, 0), |f| (Arc::as_ptr(f) as *const () as usize, f.len()));
    let slice_address = slice.address();
    let slice_size = slice.size();
    let mut h = range.address.wrapping_mul(0x517c_c1b7_2722_0a95);
    h ^= (fixed_ptr as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    h ^= (native_prefix as u64).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= range.size;
    let base =
        (((h ^ (h >> 32)) as usize) & (THREAD_GUEST_INPUTS_SETS - 1)) * THREAD_GUEST_INPUTS_WAYS;
    let matches = |e: &ThreadGuestInputsEntry| {
        e.span_start == span_start
            && e.span_end == span_end
            && e.range == range
            && e.native_prefix == native_prefix
            && e.fixed_ptr == fixed_ptr
            && e.fixed_len == fixed_len
            && e.slice_address == slice_address
            && e.slice_size == slice_size
    };
    let (hit, cleared) = THREAD_GUEST_INPUTS.with(|cell| {
        let mut cache = cell.borrow_mut();
        let mut cleared = Vec::new();
        if !cache.populated {
            cache.rev = mapping_revision;
            return (None, cleared);
        }
        if mapping_revision.wrapping_sub(cache.rev) >= 256 {
            cache.rev = mapping_revision;
            for slot in &mut cache.entries {
                if let Some(entry) = slot {
                    if entry.uses.iter().all(|u| u.range.mappings_current()) {
                        entry.checked_revision = mapping_revision;
                    } else if let Some(evicted) = slot.take() {
                        cleared.push(evicted);
                    }
                }
            }
        }
        for way in 0..THREAD_GUEST_INPUTS_WAYS {
            let idx = base + way;
            let mut stale = false;
            if let Some(e) = &mut cache.entries[idx]
                && matches(e)
            {
                if e.checked_revision == mapping_revision
                    || e.uses.iter().all(|u| u.range.mappings_current())
                {
                    e.checked_revision = mapping_revision;
                    let hit = e.uses.clone();
                    if way > 0 {
                        cache.entries[base..=idx].rotate_right(1);
                    }
                    return (Some(hit), cleared);
                }
                stale = true;
            }
            if stale && let Some(evicted) = cache.entries[idx].take() {
                cleared.push(evicted);
            }
        }
        (None, cleared)
    });
    drop(cleared);
    if let Some(hit) = hit {
        return Ok(hit);
    }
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
            slice_size.min(native_prefix as u64)
        } else {
            slice_size
        };
        uses = nvn::PhysicalInputs::single(uniform_read(slice, 0, bytes)?);
    }
    let displaced = THREAD_GUEST_INPUTS.with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.ensure_init();
        cache.populated = true;
        let entry = ThreadGuestInputsEntry {
            span_start,
            span_end,
            range,
            native_prefix,
            fixed_ptr,
            fixed_len,
            slice_address,
            slice_size,
            checked_revision: mapping_revision,
            uses: uses.clone(),
        };
        let evicted = cache.entries[base + THREAD_GUEST_INPUTS_WAYS - 1].take();
        cache.entries[base..base + THREAD_GUEST_INPUTS_WAYS].rotate_right(1);
        cache.entries[base] = Some(entry);
        evicted
    });
    drop(displaced);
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
                    if let Some((span, slice)) = bind_thread_span(device, *range) {
                        found_span = Some(span);
                        Some(slice)
                    } else if let Some(slice) = self.bind_cached_span(device, *range) {
                        found_span = slice.binding_span();
                        if let Some(span) = &found_span {
                            remember_thread_span(span.clone());
                        }
                        Some(slice)
                    } else {
                        let slice = constants::binding(device, slot, *range, &mut holes)?;
                        if holes.is_empty()
                            && let Some(span) = slice.as_ref().and_then(PhysicalSlice::binding_span)
                        {
                            found_span = Some(span.clone());
                            remember_thread_span(span.clone());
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
