//! The original stage site owns physical products, while each admission owns
//! its current descriptor and pointer receipts. Reopen only changed components.
use super::*;
use nvn::abi as vk;
mod banks;
mod lookup {
    //! Native lookup ownership belongs solely to `Material` (guard-free) or the
    //! current packet (guarded). Never retain `PhysicalSlice`s inside `StageSite`.
    use super::*;

    #[derive(Default)]
    pub(super) struct Lookup;

    impl Lookup {
        pub fn clear_if_dead(&mut self) {}

        pub fn bind(
            &mut self,
            input: &PacketInputs<'_>,
            cache: &NativeCache,
            device: &mut Device,
        ) -> Result<((u64, u32), u64, nvn::PhysicalInputs, Arc<[nvn::NullCheck]>), BootFault>
        {
            if let Some((image, query, uses)) =
                input.material.cached_lookup_entry(input.runtime_directory)
            {
                return Ok((image, query, uses.clone(), empty_null_checks()));
            }
            let mut uses: smallvec::SmallVec<[PhysicalUse; 8]> = smallvec::SmallVec::new();
            let mut checks: smallvec::SmallVec<[nvn::NullCheck; 4]> = smallvec::SmallVec::new();
            let (image, query) = input.material.lookup(
                input.runtime_directory,
                &cache.directories,
                device,
                &mut uses,
                &mut checks,
            )?;
            let uses = match uses.len() {
                0 => nvn::PhysicalInputs::default(),
                1 => nvn::PhysicalInputs::single(uses.pop().unwrap()),
                _ => uses.into_vec().into(),
            };
            let checks = if checks.is_empty() {
                empty_null_checks()
            } else {
                checks.into_vec().into()
            };
            Ok((image, query, uses, checks))
        }
    }
}
mod proof {
    //! Reopen only revoked mappings. An insertion can fill a vacancy without
    //! advancing the mapping removal revision.
    use super::*;

    #[derive(Default)]
    pub(super) struct MappingProof {
        cut: (u64, u64),
        checked_revision: std::sync::atomic::AtomicU64,
    }

    impl Clone for MappingProof {
        fn clone(&self) -> Self {
            Self {
                cut: self.cut,
                checked_revision: std::sync::atomic::AtomicU64::new(
                    self.checked_revision
                        .load(std::sync::atomic::Ordering::Relaxed),
                ),
            }
        }
    }

    impl MappingProof {
        pub fn capture(device: &Device) -> Self {
            let cut = device.mapping_cut();
            Self {
                cut,
                checked_revision: std::sync::atomic::AtomicU64::new(cut.0),
            }
        }

        /// The consumer's admitted cut contains every row this proof's
        /// product could supply. An older consumer cut proves nothing about
        /// the product's own currency, so callers keep the product.
        pub fn admitted_by(&self, device: &Device) -> bool {
            let cut = device.mapping_cut();
            self.cut.0 <= cut.0 && self.cut.1 <= cut.1
        }

        pub fn current_at<'a>(
            &self,
            cut: (u64, u64),
            revision: u64,
            uses: impl Iterator<Item = &'a PhysicalUse>,
            checks: &[nvn::NullCheck],
            holes: &[nvn::MapVacancy],
        ) -> bool {
            if self.cut.0 > cut.0 || self.cut.1 > cut.1 {
                return false;
            }
            let prev = self
                .checked_revision
                .load(std::sync::atomic::Ordering::Relaxed);
            if (prev == revision
                || (uses.into_iter().all(|usage| usage.range.mappings_current())
                    && checks.iter().all(nvn::NullCheck::mappings_current)))
                && holes.iter().all(nvn::MapVacancy::current)
            {
                if prev != revision {
                    self.checked_revision
                        .store(revision, std::sync::atomic::Ordering::Relaxed);
                }
                true
            } else {
                false
            }
        }

        pub fn current<'a>(
            &self,
            device: &Device,
            uses: impl Iterator<Item = &'a PhysicalUse>,
            checks: &[nvn::NullCheck],
            holes: &[nvn::MapVacancy],
        ) -> bool {
            self.current_with(device, holes, || {
                uses.into_iter().all(|usage| usage.range.mappings_current())
                    && checks.iter().all(nvn::NullCheck::mappings_current)
            })
        }

        pub fn current_with(
            &self,
            device: &Device,
            holes: &[nvn::MapVacancy],
            mappings_current: impl FnOnce() -> bool,
        ) -> bool {
            let cut = device.mapping_cut();
            if self.cut.0 > cut.0 || self.cut.1 > cut.1 {
                return false;
            }
            let revision = device.mapping_revision();
            let prev = self
                .checked_revision
                .load(std::sync::atomic::Ordering::Relaxed);
            if (prev == revision || mappings_current())
                && holes.iter().all(nvn::MapVacancy::current)
            {
                if prev != revision {
                    self.checked_revision
                        .store(revision, std::sync::atomic::Ordering::Relaxed);
                }
                true
            } else {
                false
            }
        }
    }
}
mod qualifier {
    //! Bind late byte selection once per consumed bank and device page table.
    use super::*;

    #[derive(Default)]
    pub(super) struct Qualifier {
        selector: std::sync::Weak<qualification::Selector>,
        source: std::sync::Weak<n::Source>,
        page_table: std::sync::Weak<nvn::PageTable>,
        banks: Vec<(usize, Bank, [u64; 3])>,
        driver_patch: Option<(u64, u64)>,
        bound: Option<Arc<dyn nvn::TextureQualifier>>,
    }
    impl Qualifier {
        pub fn bind(
            &mut self,
            selector: Option<&Arc<qualification::Selector>>,
            input: &PacketInputs<'_>,
            constants: &[n::ConstantBank; n::CBUF_COUNT],
            page_table: &Arc<nvn::PageTable>,
        ) -> Option<Arc<dyn nvn::TextureQualifier>> {
            let Some(selector) = selector else {
                *self = Self::default();
                return None;
            };
            let constant = |slot: usize| {
                let value = constants[slot];
                let address = if matches!(input.operands.banks.banks[slot], Bank::Guest(_)) {
                    value.address
                } else {
                    0
                };
                [address, u64::from(value.bytes), u64::from(value.flags)]
            };
            if self.selector.as_ptr() == Arc::as_ptr(selector)
                && self.source.as_ptr() == Arc::as_ptr(input.source)
                && self.page_table.as_ptr() == Arc::as_ptr(page_table)
                && self.driver_patch == input.driver_patch
                && self.banks.iter().all(|(slot, bank, physical)| {
                    bank.same_owner(&input.operands.banks.banks[*slot])
                        && *physical == constant(*slot)
                })
            {
                return self.bound.clone();
            }
            let mut mask = selector.bank_mask();
            self.banks.clear();
            while mask != 0 {
                let slot = mask.trailing_zeros() as usize;
                mask &= mask - 1;
                self.banks.push((
                    slot,
                    input.operands.banks.banks[slot].clone(),
                    constant(slot),
                ));
            }
            self.bound = selector.bind(input, constants, page_table.clone());
            self.selector = Arc::downgrade(selector);
            self.source = Arc::downgrade(input.source);
            self.page_table = Arc::downgrade(page_table);
            self.driver_patch = input.driver_patch;
            self.bound.clone()
        }
    }
}
mod windows;
pub(in crate::graphics::guest_shaders) use banks::user_banks_qualified;
use proof::MappingProof;
pub(super) use windows::SharedWindows;

const CACHED_PACKET_LRU: usize = 2;
const SHARED_TEMPLATE_LIMIT: usize = 1024;
const TEMPLATE_BUCKET_LIMIT: usize = 4;

#[inline]
fn empty_null_checks() -> Arc<[nvn::NullCheck]> {
    THREAD_PUBLICATION.with(|cell| cell.borrow_mut().empty_null_checks())
}

#[inline]
fn empty_holes() -> Arc<[nvn::MapVacancy]> {
    THREAD_PUBLICATION.with(|cell| cell.borrow_mut().empty_holes())
}

fn with_thread_windows_for_device<R>(
    device: &Device,
    f: impl FnOnce(&mut windows::ThreadWindows, &mut banks::ThreadSpans, &Arc<[nvn::MapVacancy]>) -> R,
) -> R {
    let mut cleared_guests: Vec<MaterializedGuestBank> = Vec::new();
    let mut dropped_uses: Vec<nvn::PhysicalInputs> = Vec::new();
    let mut dropped_resolved: Vec<Arc<windows::Resolved>> = Vec::new();
    let result = THREAD_PUBLICATION.with(|cell| {
        let mut tl = cell.borrow_mut();
        tl.ensure_device(
            device,
            &mut cleared_guests,
            &mut dropped_uses,
            &mut dropped_resolved,
        );
        let empty = tl.empty_holes();
        let ThreadPublication { windows, spans, .. } = &mut *tl;
        f(windows, spans, &empty)
    });
    drop(cleared_guests);
    drop(dropped_uses);
    drop(dropped_resolved);
    result
}

fn with_thread_spans_for_device<R>(
    device: &Device,
    f: impl FnOnce(&mut banks::ThreadSpans) -> R,
) -> R {
    let mut cleared_guests: Vec<MaterializedGuestBank> = Vec::new();
    let mut dropped_uses: Vec<nvn::PhysicalInputs> = Vec::new();
    let mut dropped_resolved: Vec<Arc<windows::Resolved>> = Vec::new();
    let result = THREAD_PUBLICATION.with(|cell| {
        let mut tl = cell.borrow_mut();
        tl.ensure_device(
            device,
            &mut cleared_guests,
            &mut dropped_uses,
            &mut dropped_resolved,
        );
        f(&mut tl.spans)
    });
    drop(cleared_guests);
    drop(dropped_uses);
    drop(dropped_resolved);
    result
}

fn with_thread_spans<R>(f: impl FnOnce(&mut banks::ThreadSpans) -> R) -> R {
    THREAD_PUBLICATION.with(|cell| f(&mut cell.borrow_mut().spans))
}

#[inline]
fn merge_holes(
    static_holes: &Arc<[nvn::MapVacancy]>,
    window_holes: Arc<[nvn::MapVacancy]>,
) -> Arc<[nvn::MapVacancy]> {
    if static_holes.is_empty() {
        return window_holes;
    }
    if window_holes.is_empty() {
        return static_holes.clone();
    }
    let mut merged = Vec::with_capacity(static_holes.len() + window_holes.len());
    merged.extend(static_holes.iter().cloned());
    merged.extend(window_holes.iter().cloned());
    merged.sort_unstable_by_key(nvn::MapVacancy::identity);
    merged.dedup_by_key(|hole| hole.identity());
    merged.into()
}

#[inline]
fn combine_uses(
    static_uses: &nvn::PhysicalInputs,
    dynamic_uses: &mut [nvn::PhysicalInputs],
    transient_slices: &[PhysicalSlice],
) -> nvn::PhysicalInputs {
    nvn::PhysicalInputs::join_with_private_slices(static_uses, dynamic_uses, transient_slices)
}

/// Pack pre-validated host-qualified contiguous physical spans for
/// `Analysis::ssbo_hint_slots` into uninitialized `out[..count * MEMORY_SPAN_WORDS]`.
/// Returns `Some(count)` when at least one slot is valid (all `count * 8` words initialized).
#[inline]
fn pack_ssbo_hints(
    slots: &[u8],
    dense: &[windows::CompactSsboHint],
    out: &mut [std::mem::MaybeUninit<u32>; 16 * n::MEMORY_SPAN_WORDS],
) -> Option<u32> {
    if slots.is_empty() || dense.is_empty() {
        return None;
    }
    let count = slots.len().min(16);
    let mut any_valid = false;
    for (i, &slot) in slots[..count].iter().enumerate() {
        let at = i * n::MEMORY_SPAN_WORDS;
        let words = if let Some(h) = dense.iter().find(|h| h.slot == slot) {
            any_valid = true;
            n::MemorySpan {
                guest: h.guest,
                physical: h.phys,
                bytes: u64::from(h.bytes),
                access: u32::from(h.access),
            }
            .words()
        } else {
            [0u32; n::MEMORY_SPAN_WORDS]
        };
        for (j, w) in words.into_iter().enumerate() {
            out[at + j].write(w);
        }
    }
    any_valid.then_some(count as u32)
}

#[inline]
fn template_key(
    source_ptr: usize,
    material_ptr: usize,
    artifact_ptr: usize,
    active_slots: u32,
    runtime_directory: bool,
) -> u64 {
    use std::hash::Hasher;
    let mut h = platform::fast_hash::FastHasher::default();
    h.write_usize(source_ptr);
    h.write_usize(material_ptr);
    h.write_usize(artifact_ptr);
    h.write_u32(active_slots);
    h.write_u8(u8::from(runtime_directory));
    h.finish()
}

#[derive(Default)]
struct TemplateTable {
    buckets: platform::fast_hash::FastHashMap<u64, smallvec::SmallVec<[Arc<CachedPacket>; 2]>>,
    order: std::collections::VecDeque<u64>,
    count: usize,
}

/// Shared per-`StageTemplate` packet-template cache decoupled from `StageSite`,
/// control-memory slot matching, and per-draw buffer/window addresses.
/// Hash-indexed by `(source, material, artifact, active_slots, runtime_directory)`
/// so draws with different per-object UBO/SSBO addresses hit in O(1) across all
/// parallel `nvn-record-*` workers without `StageSite::publication` locks.
#[derive(Default)]
pub(in crate::graphics::guest_shaders) struct TemplateCache {
    entries: std::sync::RwLock<TemplateTable>,
}

const THREAD_PACKET_SETS: usize = 512;
const THREAD_PACKET_WAYS: usize = 4;
const THREAD_PACKET_LEN: usize = THREAD_PACKET_SETS * THREAD_PACKET_WAYS;

struct ThreadPackets {
    /// Compact 16 KB L1-hot SoA tags parallel to `entries` (`0` = empty).
    tags: Vec<u64>,
    entries: Vec<Option<Arc<CachedPacket>>>,
}

impl ThreadPackets {
    const fn new() -> Self {
        Self {
            tags: Vec::new(),
            entries: Vec::new(),
        }
    }

    #[inline]
    fn ensure_init(&mut self) {
        if self.entries.is_empty() {
            self.tags.resize(THREAD_PACKET_LEN, 0);
            self.entries.resize_with(THREAD_PACKET_LEN, || None);
        }
    }
}

const THREAD_MAT_GUEST_SETS: usize = 1024;
const THREAD_MAT_GUEST_WAYS: usize = 4;
const THREAD_MAT_GUEST_LEN: usize = THREAD_MAT_GUEST_SETS * THREAD_MAT_GUEST_WAYS;

struct MaterializedGuestBank {
    range: Range,
    native_prefix: usize,
    fixed_ptr: usize,
    fixed_len: usize,
    _fixed_weak: Option<std::sync::Weak<[std::ops::Range<u32>]>>,
    cut: (u64, u64),
    checked_revision: u64,
    bank: n::ConstantBank,
    uses: nvn::PhysicalInputs,
}

struct ThreadMaterializedGuestBanks {
    rev: u64,
    populated: bool,
    /// Compact 32 KB L1-resident SoA tags parallel to `entries` (`0` = empty).
    tags: Vec<u64>,
    entries: Vec<Option<MaterializedGuestBank>>,
}

impl ThreadMaterializedGuestBanks {
    const fn new() -> Self {
        Self {
            rev: 0,
            populated: false,
            tags: Vec::new(),
            entries: Vec::new(),
        }
    }

    #[inline]
    fn ensure_init(&mut self) {
        if self.entries.is_empty() {
            self.tags.resize(THREAD_MAT_GUEST_LEN, 0);
            self.entries.resize_with(THREAD_MAT_GUEST_LEN, || None);
        }
    }

    fn clear(&mut self, cleared: &mut Vec<MaterializedGuestBank>) {
        self.populated = false;
        self.tags.fill(0);
        for slot in &mut self.entries {
            if let Some(evicted) = slot.take() {
                cleared.push(evicted);
            }
        }
    }
}

struct ThreadPublication {
    /// Live weak page-table anchor preventing ABA address reuse so one pointer
    /// compare proves all thread-local physical uses belong to `device`.
    device_page_table: std::sync::Weak<nvn::PageTable>,
    packets: ThreadPackets,
    guest_banks: ThreadMaterializedGuestBanks,
    windows: windows::ThreadWindows,
    spans: banks::ThreadSpans,
    empty_holes: Option<Arc<[nvn::MapVacancy]>>,
    empty_null_checks: Option<Arc<[nvn::NullCheck]>>,
}

impl ThreadPublication {
    const fn new() -> Self {
        Self {
            device_page_table: std::sync::Weak::new(),
            packets: ThreadPackets::new(),
            guest_banks: ThreadMaterializedGuestBanks::new(),
            windows: windows::ThreadWindows::new(),
            spans: banks::ThreadSpans::new(),
            empty_holes: None,
            empty_null_checks: None,
        }
    }

    #[inline]
    fn ensure_device(
        &mut self,
        device: &Device,
        cleared_guests: &mut Vec<MaterializedGuestBank>,
        dropped_uses: &mut Vec<nvn::PhysicalInputs>,
        dropped_resolved: &mut Vec<Arc<windows::Resolved>>,
    ) {
        let pt = device.page_table();
        if std::ptr::eq(self.device_page_table.as_ptr(), Arc::as_ptr(pt)) {
            return;
        }
        self.guest_banks.clear(cleared_guests);
        self.windows.clear(dropped_uses, dropped_resolved);
        self.spans.clear();
        self.device_page_table = Arc::downgrade(pt);
    }

    #[inline]
    fn empty_holes(&mut self) -> Arc<[nvn::MapVacancy]> {
        self.empty_holes
            .get_or_insert_with(|| Arc::from([]))
            .clone()
    }

    #[inline]
    fn empty_null_checks(&mut self) -> Arc<[nvn::NullCheck]> {
        self.empty_null_checks
            .get_or_insert_with(|| Arc::from([]))
            .clone()
    }
}

thread_local! {
    static THREAD_PUBLICATION: std::cell::RefCell<ThreadPublication> =
        const { std::cell::RefCell::new(ThreadPublication::new()) };
}

#[inline]
fn guest_bank_hash(range: Range, native_prefix: usize, fixed_ptr: usize) -> u64 {
    let mut h = range.address.wrapping_mul(0x517c_c1b7_2722_0a95);
    h ^= (fixed_ptr as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    h ^= (native_prefix as u64).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= range.size;
    h ^ (h >> 32)
}

#[inline]
fn guest_bank_set_and_tag(range: Range, native_prefix: usize, fixed_ptr: usize) -> (usize, u64) {
    let h = guest_bank_hash(range, native_prefix, fixed_ptr);
    (
        ((h as usize) & (THREAD_MAT_GUEST_SETS - 1)) * THREAD_MAT_GUEST_WAYS,
        h.max(1),
    )
}

fn cache_thread_packet_in(
    packets: &mut ThreadPackets,
    entry: Arc<CachedPacket>,
) -> Option<Arc<CachedPacket>> {
    let tag = entry.template_key.max(1);
    let base = ((entry.template_key as usize) & (THREAD_PACKET_SETS - 1)) * THREAD_PACKET_WAYS;
    packets.ensure_init();
    let target = Arc::as_ptr(&entry);
    for way in 0..THREAD_PACKET_WAYS {
        let idx = base + way;
        if packets.tags[idx] == tag
            && packets.entries[idx]
                .as_ref()
                .is_some_and(|e| Arc::as_ptr(e) == target)
        {
            if way != 0 {
                packets.tags[base..=idx].rotate_right(1);
                packets.entries[base..=idx].rotate_right(1);
            }
            return None;
        }
    }
    let tail = packets.entries[base + THREAD_PACKET_WAYS - 1].take();
    packets.tags[base..base + THREAD_PACKET_WAYS].rotate_right(1);
    packets.entries[base..base + THREAD_PACKET_WAYS].rotate_right(1);
    packets.tags[base] = tag;
    packets.entries[base] = Some(entry);
    tail
}

fn cache_thread_packet(entry: Arc<CachedPacket>) {
    let evicted = THREAD_PUBLICATION.with(|cell| {
        let mut tl = cell.borrow_mut();
        cache_thread_packet_in(&mut tl.packets, entry)
    });
    drop(evicted);
}

impl TemplateCache {
    pub(in crate::graphics::guest_shaders) fn try_materialize(
        &self,
        input: &PacketInputs<'_>,
        cache: Option<&NativeCache>,
        device: &Device,
    ) -> Option<Arc<StagePacket>> {
        let active_slots = input
            .bank_plan
            .map_or((1 << n::CBUF_COUNT) - 1, |plan| plan.slots);
        let key = template_key(
            Arc::as_ptr(input.source) as usize,
            Arc::as_ptr(input.material) as usize,
            Arc::as_ptr(input.artifact) as usize,
            active_slots,
            input.runtime_directory,
        );
        let base = ((key as usize) & (THREAD_PACKET_SETS - 1)) * THREAD_PACKET_WAYS;
        let cut = device.mapping_cut();
        let mapping_revision = device.mapping_revision();
        let mut cleared_guests: Vec<MaterializedGuestBank> = Vec::new();
        let mut dropped_uses: Vec<nvn::PhysicalInputs> = Vec::new();
        let mut dropped_resolved: Vec<Arc<windows::Resolved>> = Vec::new();
        let tls_result = THREAD_PUBLICATION.with(|cell| {
            let mut tl = cell.borrow_mut();
            tl.ensure_device(
                device,
                &mut cleared_guests,
                &mut dropped_uses,
                &mut dropped_resolved,
            );
            let empty_holes = tl.empty_holes();
            let empty_null_checks = tl.empty_null_checks();
            let ThreadPublication {
                packets,
                guest_banks,
                windows,
                spans,
                ..
            } = &mut *tl;
            if packets.tags.is_empty() {
                return None;
            }
            let pkt_tag = key.max(1);
            for way in 0..THREAD_PACKET_WAYS {
                let idx = base + way;
                if packets.tags[idx] != pkt_tag {
                    continue;
                }
                if let Some(entry) = &packets.entries[idx]
                    && entry.template_key == key
                    && entry.matches_inputs(input, active_slots, device)
                    && entry.mappings_current_at(device, cut, mapping_revision)
                {
                    return Some(entry.materialize_with(
                        input,
                        cache.map(|c| &c.windows),
                        device,
                        cut,
                        mapping_revision,
                        None,
                        guest_banks,
                        windows,
                        spans,
                        &empty_holes,
                        &empty_null_checks,
                        &mut cleared_guests,
                        &mut dropped_uses,
                        &mut dropped_resolved,
                    ));
                }
            }
            None
        });
        drop(cleared_guests);
        drop(dropped_uses);
        drop(dropped_resolved);
        if let Some(packet) = tls_result {
            return packet;
        }
        let matched = {
            let table = self.entries.read().ok()?;
            let bucket = table.buckets.get(&key)?;
            let mut found = None;
            for entry in bucket.iter() {
                if entry.matches_inputs(input, active_slots, device)
                    && entry.mappings_current_at(device, cut, mapping_revision)
                {
                    found = Some(entry.clone());
                    break;
                }
            }
            found?
        };
        let mut evicted_pkt = None;
        let mut cleared_guests: Vec<MaterializedGuestBank> = Vec::new();
        let mut dropped_uses: Vec<nvn::PhysicalInputs> = Vec::new();
        let mut dropped_resolved: Vec<Arc<windows::Resolved>> = Vec::new();
        let packet = THREAD_PUBLICATION.with(|cell| {
            let mut tl = cell.borrow_mut();
            tl.ensure_device(
                device,
                &mut cleared_guests,
                &mut dropped_uses,
                &mut dropped_resolved,
            );
            let empty_holes = tl.empty_holes();
            let empty_null_checks = tl.empty_null_checks();
            let ThreadPublication {
                packets,
                guest_banks,
                windows,
                spans,
                ..
            } = &mut *tl;
            evicted_pkt = cache_thread_packet_in(packets, matched.clone());
            matched.materialize_with(
                input,
                cache.map(|c| &c.windows),
                device,
                cut,
                mapping_revision,
                None,
                guest_banks,
                windows,
                spans,
                &empty_holes,
                &empty_null_checks,
                &mut cleared_guests,
                &mut dropped_uses,
                &mut dropped_resolved,
            )
        });
        drop(evicted_pkt);
        drop(cleared_guests);
        drop(dropped_uses);
        drop(dropped_resolved);
        packet
    }

    fn remember(&self, entry: Arc<CachedPacket>) {
        let key = entry.template_key;
        let prefer_front = entry.has_exact_guest_bank();
        let mut dropped: smallvec::SmallVec<[Arc<CachedPacket>; 8]> = smallvec::SmallVec::new();
        {
            let Ok(mut guard) = self.entries.write() else {
                return;
            };
            let table = &mut *guard;
            if let Some(bucket) = table.buckets.get_mut(&key) {
                let mut i = 0;
                while i < bucket.len() {
                    let old = &bucket[i];
                    let dead = !old.is_live();
                    let duplicate = !dead
                        && old.source.as_ptr() == entry.source.as_ptr()
                        && old.material.as_ptr() == entry.material.as_ptr()
                        && Arc::ptr_eq(&old.artifact, &entry.artifact)
                        && old.active_slots == entry.active_slots
                        && old.runtime_directory == entry.runtime_directory
                        && old.partial_descriptors == entry.partial_descriptors
                        && old.emit_immutable_root == entry.emit_immutable_root
                        && old.driver_patch == entry.driver_patch
                        && old.same_bank_shape(&entry);
                    if dead || duplicate {
                        dropped.push(bucket.swap_remove(i));
                        table.count -= 1;
                    } else {
                        i += 1;
                    }
                }
                while bucket.len() >= TEMPLATE_BUCKET_LIMIT {
                    dropped.push(bucket.remove(0));
                    table.count -= 1;
                }
                if prefer_front {
                    bucket.insert(0, entry);
                } else {
                    bucket.push(entry);
                }
                table.count += 1;
            } else {
                if table.buckets.is_empty() {
                    table.buckets.reserve(16);
                }
                let mut bucket = smallvec::SmallVec::new();
                bucket.push(entry);
                table.buckets.insert(key, bucket);
                table.order.push_back(key);
                table.count += 1;
            }
            while table.count > SHARED_TEMPLATE_LIMIT && table.order.len() > 1 {
                let Some(old_key) = table.order.pop_front() else {
                    break;
                };
                if old_key == key {
                    table.order.push_back(old_key);
                    continue;
                }
                if let Some(mut bucket) = table.buckets.remove(&old_key) {
                    table.count -= bucket.len();
                    dropped.extend(bucket.drain(..));
                }
            }
        }
        // Offload evicted/dead `Arc<CachedPacket>` drops off the hot worker thread.
        if !dropped.is_empty() {
            crate::graphics::guest_commands::offload_drop(dropped);
        }
    }
}

#[derive(Default)]
pub(in crate::graphics::guest_shaders) struct Publication {
    banks: [banks::Binding; n::CBUF_COUNT],
    windows: windows::Windows,
    lookup: lookup::Lookup,
    root: nvn::DataPublication,
    qualifier: qualifier::Qualifier,
    facts: Option<Facts>,
    cached: Vec<Arc<CachedPacket>>,
}
#[derive(Clone, Copy)]
enum CachedBank {
    Ignored,
    Private,
    IgnoredBytes,
    Empty,
    EmptyBytes,
    Source {
        offset: usize,
        len: usize,
    },
    /// Exact guest range (fallback when a UBO has holes or no contiguous BindingSpan).
    GuestExact(Range),
    /// Dynamic pool-span match: matches ANY non-empty `Bank::Guest(Range)`,
    /// resolved dynamically via `spec.span` or thread-local `BindingSpan` caches.
    GuestSpan,
}
impl CachedBank {
    #[inline]
    fn matches(self, bank: &Bank) -> bool {
        match (self, bank) {
            (Self::Ignored, _) => true,
            (Self::Private, Bank::Bytes(b)) => b.len() > 0,
            (Self::IgnoredBytes, Bank::Bytes(_)) => true,
            (Self::Empty, Bank::Empty) => true,
            (Self::Empty, Bank::Guest(r)) => r.address == 0 || r.size == 0,
            (Self::EmptyBytes, Bank::Bytes(b)) => b.len() == 0,
            (Self::Source { offset, len }, Bank::Source { offset: o, len: l }) => {
                offset == *o && len == *l
            }
            (Self::GuestExact(range), Bank::Guest(other)) => range == *other,
            (Self::GuestSpan, Bank::Guest(other)) => other.address != 0 && other.size != 0,
            _ => false,
        }
    }

    #[inline]
    fn same_shape(self, other: Self) -> bool {
        match (self, other) {
            (Self::Ignored, Self::Ignored)
            | (Self::Private, Self::Private)
            | (Self::IgnoredBytes, Self::IgnoredBytes)
            | (Self::Empty, Self::Empty)
            | (Self::EmptyBytes, Self::EmptyBytes)
            | (Self::GuestSpan, Self::GuestSpan) => true,
            (Self::Source { offset: a, len: b }, Self::Source { offset: c, len: d }) => {
                a == c && b == d
            }
            (Self::GuestExact(a), Self::GuestExact(b)) => a == b,
            _ => false,
        }
    }
}

/// Slab-free cached packet template: retains ZERO ReBAR slab `Arc<Buffer>`
/// references across frames and ZERO per-draw window bindings, materializing
/// transient slices, dynamic guest UBO spans, and declared windows on hit.
struct CachedPacket {
    template_key: u64,
    source: std::sync::Weak<n::Source>,
    active_slots: u32,
    banks: [CachedBank; n::CBUF_COUNT],
    material: std::sync::Weak<Material>,
    driver_patch: Option<(u64, u64)>,
    runtime_directory: bool,
    partial_descriptors: bool,
    proof: MappingProof,
    null_checks: Arc<[nvn::NullCheck]>,
    holes: Arc<[nvn::MapVacancy]>,
    artifact: Arc<n::Artifact>,
    defer_material: bool,
    selector: Option<Arc<qualification::Selector>>,
    qualifier: Option<Arc<dyn nvn::TextureQualifier>>,
    qualifier_recheck: bool,
    subgroup32: bool,
    base_state: n::RootState,
    base_words: [u32; n::ROOT_WORDS],
    static_uses: nvn::PhysicalInputs,
    /// When true, `Material::cached_lookup_inputs` supplies the guard-free lookup
    /// slices during `materialize` so dead `CachedPacket`s never pin VRAM pages.
    borrow_material_lookup: bool,
    private_banks: smallvec::SmallVec<[banks::PrivateSpec; 2]>,
    guest_spans: smallvec::SmallVec<[banks::GuestSpanSpec; 4]>,
    emit_immutable_root: bool,
}
impl CachedPacket {
    fn is_live(&self) -> bool {
        self.source.strong_count() != 0 && self.material.strong_count() != 0
    }

    fn has_exact_guest_bank(&self) -> bool {
        let mut mask = self.active_slots;
        while mask != 0 {
            let slot = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            if matches!(self.banks[slot], CachedBank::GuestExact(_)) {
                return true;
            }
        }
        false
    }

    fn same_bank_shape(&self, other: &Self) -> bool {
        let mut mask = self.active_slots | other.active_slots;
        while mask != 0 {
            let slot = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            if !self.banks[slot].same_shape(other.banks[slot]) {
                return false;
            }
        }
        true
    }

    fn matches_inputs(&self, input: &PacketInputs<'_>, active_slots: u32, device: &Device) -> bool {
        if self.active_slots != active_slots
            || input.patch_first_group
            || self.source.as_ptr() != Arc::as_ptr(input.source)
            || self.material.as_ptr() != Arc::as_ptr(input.material)
            || !Arc::ptr_eq(&self.artifact, input.artifact)
            || self.driver_patch != input.driver_patch
            || self.runtime_directory != input.runtime_directory
            || self.partial_descriptors != device.caps().partial_descriptors
            || self.emit_immutable_root
                != (device.generated_commands_enabled() && input.graphics_request.is_some())
            || self.base_state.memory_address != device.page_table_bda()
            || self.base_state.memory_count != device.page_table_entries()
        {
            return false;
        }
        let mut mask = active_slots;
        while mask != 0 {
            let slot = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            if !self.banks[slot].matches(&input.operands.banks.banks[slot]) {
                return false;
            }
        }
        true
    }

    fn mappings_current_at(&self, device: &Device, cut: (u64, u64), revision: u64) -> bool {
        self.proof.current_at(
            cut,
            revision,
            self.static_uses.iter(),
            &self.null_checks,
            &self.holes,
        ) && self.guest_spans.iter().all(|g| g.span.current(device))
    }

    #[allow(clippy::too_many_arguments)]
    fn materialize_with(
        &self,
        input: &PacketInputs<'_>,
        shared_windows: Option<&SharedWindows>,
        device: &Device,
        cut: (u64, u64),
        mapping_revision: u64,
        qualifier_cache: Option<&mut qualifier::Qualifier>,
        guest_banks: &mut ThreadMaterializedGuestBanks,
        windows: &mut windows::ThreadWindows,
        spans: &mut banks::ThreadSpans,
        empty_holes: &Arc<[nvn::MapVacancy]>,
        empty_null_checks: &Arc<[nvn::NullCheck]>,
        cleared_guests: &mut Vec<MaterializedGuestBank>,
        dropped_uses: &mut Vec<nvn::PhysicalInputs>,
        dropped_resolved: &mut Vec<Arc<windows::Resolved>>,
    ) -> Option<Arc<StagePacket>> {
        let mut root_words = self.base_words;
        root_words[3] = input.words.flags;
        root_words[82] = input.words.alpha_reference;
        root_words[83] = input.words.first_mesh_group;
        let mut qualifier_constants = self.qualifier_recheck.then_some(self.base_state.constants);
        let mut transient_slices: smallvec::SmallVec<[PhysicalSlice; 4]> =
            smallvec::SmallVec::new();
        let mut dynamic_uses: windows::DynamicUses = smallvec::SmallVec::new();
        let null_checks = if self.borrow_material_lookup {
            let lookup_uses = input
                .material
                .cached_lookup_inputs(self.runtime_directory)?;
            if !lookup_uses.is_empty() {
                dynamic_uses.push(lookup_uses.clone());
            }
            if self.null_checks.is_empty() {
                empty_null_checks.clone()
            } else {
                self.null_checks.clone()
            }
        } else {
            let mut lookup_uses: smallvec::SmallVec<[PhysicalUse; 8]> = smallvec::SmallVec::new();
            let mut lookup_checks: smallvec::SmallVec<[nvn::NullCheck; 4]> =
                smallvec::SmallVec::new();
            let (image, query) = input
                .material
                .bind_cached_guarded_lookup(
                    self.runtime_directory,
                    device,
                    &mut lookup_uses,
                    &mut lookup_checks,
                )?
                .ok()?;
            root_words[2] = image.1;
            root_words[n::ROOT_IMAGES_WORD as usize] = image.0 as u32;
            root_words[n::ROOT_IMAGES_WORD as usize + 1] = (image.0 >> 32) as u32;
            root_words[n::ROOT_QUERY_WORD as usize] = query as u32;
            root_words[n::ROOT_QUERY_WORD as usize + 1] = (query >> 32) as u32;
            match lookup_uses.len() {
                0 => {}
                1 => dynamic_uses.push(nvn::PhysicalInputs::single(lookup_uses.pop().unwrap())),
                _ => dynamic_uses.push(lookup_uses.into_vec().into()),
            }
            if lookup_checks.is_empty() {
                empty_null_checks.clone()
            } else {
                lookup_checks.into_vec().into()
            }
        };
        if !self.guest_spans.is_empty() {
            if guest_banks.populated && mapping_revision.wrapping_sub(guest_banks.rev) >= 64 {
                guest_banks.rev = mapping_revision;
                for (idx, slot) in guest_banks.entries.iter_mut().enumerate() {
                    if let Some(entry) = slot {
                        if entry.uses.iter().all(|u| u.range.mappings_current()) {
                            entry.checked_revision = mapping_revision;
                        } else if let Some(evicted) = slot.take() {
                            guest_banks.tags[idx] = 0;
                            cleared_guests.push(evicted);
                        }
                    }
                }
            }
            for spec in &self.guest_spans {
                let slot = spec.slot as usize;
                let Bank::Guest(range) = input.operands.banks.banks[slot] else {
                    return None;
                };
                let (fixed_ptr, fixed_len) = spec
                    .fixed
                    .as_ref()
                    .map_or((0, 0), |f| (Arc::as_ptr(f) as *const () as usize, f.len()));
                let (base, tag) = guest_bank_set_and_tag(range, spec.native_prefix, fixed_ptr);
                let mut hit = None;
                if guest_banks.populated {
                    for way in 0..THREAD_MAT_GUEST_WAYS {
                        let idx = base + way;
                        if guest_banks.tags[idx] != tag {
                            continue;
                        }
                        let mut stale = false;
                        if let Some(e) = &mut guest_banks.entries[idx]
                            && e.range == range
                            && e.native_prefix == spec.native_prefix
                            && e.fixed_ptr == fixed_ptr
                            && e.fixed_len == fixed_len
                            && e.cut.0 <= cut.0
                            && e.cut.1 <= cut.1
                        {
                            if e.checked_revision == mapping_revision
                                || e.uses.iter().all(|u| u.range.mappings_current())
                            {
                                e.checked_revision = mapping_revision;
                                hit = Some((way, e.bank, e.uses.clone()));
                                break;
                            }
                            stale = true;
                        }
                        if stale && let Some(evicted) = guest_banks.entries[idx].take() {
                            guest_banks.tags[idx] = 0;
                            cleared_guests.push(evicted);
                        }
                    }
                }
                if let Some((way, bank, bank_uses)) = hit {
                    if way != 0 {
                        guest_banks.tags.swap(base, base + way);
                        guest_banks.entries.swap(base, base + way);
                    }
                    let at = n::ROOT_CBUF_WORD as usize + slot * 4;
                    root_words[at] = bank.address as u32;
                    root_words[at + 1] = (bank.address >> 32) as u32;
                    root_words[at + 2] = bank.bytes;
                    root_words[at + 3] = bank.flags;
                    if let Some(constants) = &mut qualifier_constants {
                        constants[slot] = bank;
                    }
                    if !bank_uses.is_empty() {
                        dynamic_uses.push(bank_uses);
                    }
                    continue;
                }
                let slice = if let Some(slice) = spec.span.bind(device, range.address, range.size) {
                    slice
                } else if let Some((_, slice)) = spans.bind(device, range) {
                    slice
                } else if let Some((span, slice)) = windows.bind_span(device, range) {
                    spans.remember(span);
                    slice
                } else {
                    let mut holes = Vec::new();
                    let coverage = device
                        .binding_coverage(range.address, range.size, &mut holes)
                        .ok()?;
                    if !holes.is_empty() {
                        return None;
                    }
                    let nvn::BindingCoverage::Dense((_, slice)) = coverage else {
                        return None;
                    };
                    let span = slice.binding_span()?;
                    spans.remember(span);
                    slice
                };
                let bank = constant(slice.address(), slice.size()).ok()?;
                let at = n::ROOT_CBUF_WORD as usize + slot * 4;
                root_words[at] = bank.address as u32;
                root_words[at + 1] = (bank.address >> 32) as u32;
                root_words[at + 2] = bank.bytes;
                root_words[at + 3] = bank.flags;
                if let Some(constants) = &mut qualifier_constants {
                    constants[slot] = bank;
                }
                let bank_uses = banks::build_dynamic_guest_inputs(
                    &slice,
                    spec.native_prefix,
                    spec.fixed.as_ref(),
                )
                .ok()?;
                if !bank_uses.is_empty() {
                    guest_banks.ensure_init();
                    if !guest_banks.populated {
                        guest_banks.rev = mapping_revision;
                        guest_banks.populated = true;
                    }
                    if let Some(evicted) =
                        guest_banks.entries[base + THREAD_MAT_GUEST_WAYS - 1].take()
                    {
                        cleared_guests.push(evicted);
                    }
                    guest_banks.tags[base..base + THREAD_MAT_GUEST_WAYS].rotate_right(1);
                    guest_banks.entries[base..base + THREAD_MAT_GUEST_WAYS].rotate_right(1);
                    guest_banks.tags[base] = tag;
                    guest_banks.entries[base] = Some(MaterializedGuestBank {
                        range,
                        native_prefix: spec.native_prefix,
                        fixed_ptr,
                        fixed_len,
                        _fixed_weak: spec.fixed.as_ref().map(Arc::downgrade),
                        cut,
                        checked_revision: mapping_revision,
                        bank,
                        uses: bank_uses.clone(),
                    });
                    dynamic_uses.push(bank_uses);
                }
            }
        }
        let mut hint_buf = [std::mem::MaybeUninit::<u32>::uninit(); 16 * n::MEMORY_SPAN_WORDS];
        let mut hint_count = None;
        let window_holes = if input.operands.windows.is_empty() {
            empty_holes.clone()
        } else {
            let wants_ssbo_hints = !input.analysis.ssbo_hint_slots.is_empty();
            windows::resolve_dynamic_in(
                windows,
                spans,
                &input.operands.windows,
                shared_windows,
                device,
                mapping_revision,
                cut,
                empty_holes,
                &mut dynamic_uses,
                wants_ssbo_hints.then_some((
                    input.analysis.ssbo_hint_slots.as_slice(),
                    &mut hint_buf,
                    &mut hint_count,
                )),
                dropped_uses,
                dropped_resolved,
            )
            .ok()?
        };
        if !self.private_banks.is_empty() {
            let mut pub_scratch = nvn::DataPublication::default();
            for spec in &self.private_banks {
                let slot = spec.slot as usize;
                let Bank::Bytes(bytes) = &input.operands.banks.banks[slot] else {
                    return None;
                };
                if bytes.len() == 0 {
                    return None;
                }
                let prefix = spec.native_prefix.min(bytes.len()).next_multiple_of(4);
                let slice = bytes
                    .publish(
                        &mut pub_scratch,
                        device,
                        prefix,
                        spec.fixed.as_ref(),
                        spec.ignored,
                    )
                    .ok()?;
                let bank = banks::immutable_constant(slice.address(), slice.size()).ok()?;
                let at = n::ROOT_CBUF_WORD as usize + slot * 4;
                root_words[at] = bank.address as u32;
                root_words[at + 1] = (bank.address >> 32) as u32;
                root_words[at + 2] = bank.bytes;
                root_words[at + 3] = bank.flags;
                if let Some(constants) = &mut qualifier_constants {
                    constants[slot] = bank;
                }
                transient_slices.push(slice);
            }
        }
        let (root_slice, immutable_root) = if let Some(count) = hint_count {
            let hint_words = unsafe {
                std::slice::from_raw_parts(
                    hint_buf.as_ptr().cast::<u32>(),
                    count as usize * n::MEMORY_SPAN_WORDS,
                )
            };
            if self.emit_immutable_root {
                let (slice, receipt) = nvn::DataPublication::publish_root_inline_with_hints(
                    device,
                    root_words,
                    hint_words,
                    n::ROOT_HINTS_WORD as usize,
                    n::ROOT_HINT_COUNT_WORD as usize,
                    count,
                )
                .ok()?;
                (slice, Some(receipt))
            } else {
                (
                    nvn::DataPublication::publish_root_with_hints(
                        device,
                        root_words,
                        hint_words,
                        n::ROOT_HINTS_WORD as usize,
                        n::ROOT_HINT_COUNT_WORD as usize,
                        count,
                    )
                    .ok()?,
                    None,
                )
            }
        } else if self.emit_immutable_root {
            let (slice, receipt) =
                nvn::DataPublication::publish_root_inline(device, root_words).ok()?;
            (slice, Some(receipt))
        } else {
            (
                nvn::DataPublication::publish_words_slice(device, &root_words).ok()?,
                None,
            )
        };
        let address = root_slice.address();
        transient_slices.push(root_slice);
        let bound_qualifier = if let Some(constants) = &qualifier_constants {
            if let Some(q_cache) = qualifier_cache {
                q_cache.bind(
                    self.selector.as_ref(),
                    input,
                    constants,
                    device.page_table(),
                )
            } else {
                self.selector.as_ref().and_then(|selector| {
                    selector.bind(input, constants, device.page_table().clone())
                })
            }
        } else {
            self.qualifier.clone()
        };
        let uses = combine_uses(&self.static_uses, &mut dynamic_uses, &transient_slices);
        let holes = merge_holes(&self.holes, window_holes);
        let material_native = input
            .material
            .cached_native_material(self.defer_material)
            .cloned();
        Some(Arc::new(StagePacket {
            witnesses: input.witnesses.clone(),
            diagnostic_source: None,
            null_checks,
            holes,
            artifact: self.artifact.clone(),
            graphics_request: input.graphics_request.cloned(),
            rate_selector: input.rate_selector,
            root: address,
            immutable_root,
            uses,
            layout: input.layout.clone(),
            material: material_native,
            qualifier: bound_qualifier,
            indirect_driver: None,
            driver_copy_words: 0,
            indirect_first_group: None,
            subgroup32: self.subgroup32,
            scene: None,
            scene_origin_reader: false,
        }))
    }
}
struct Facts {
    source: Arc<n::Source>,
    artifact: Arc<n::Artifact>,
    diagnostic: bool,
    scene: Option<n::ScenePostprocessStage>,
    origin_reader: bool,
    stage: vk::ShaderStageFlags,
    fault: u64,
    tagged: bool,
    prefixes: [usize; n::CBUF_COUNT],
    read_ranges: Option<Arc<n::Analysis>>,
}
impl Facts {
    fn same_code(&self, input: &PacketInputs<'_>, diagnostic: bool) -> bool {
        self.diagnostic == diagnostic
            && Arc::ptr_eq(&self.source, input.source)
            && Arc::ptr_eq(&self.artifact, input.artifact)
    }
}
impl Publication {
    pub(in crate::graphics::guest_shaders) fn try_cached(
        &mut self,
        input: &PacketInputs<'_>,
        device: &Device,
    ) -> Option<Arc<StagePacket>> {
        self.try_cached_with(input, None, device)
    }

    fn try_cached_with(
        &mut self,
        input: &PacketInputs<'_>,
        shared_windows: Option<&SharedWindows>,
        device: &Device,
    ) -> Option<Arc<StagePacket>> {
        let active_slots = input
            .bank_plan
            .map_or((1 << n::CBUF_COUNT) - 1, |plan| plan.slots);
        let Self {
            cached,
            qualifier,
            lookup,
            ..
        } = self;
        lookup.clear_if_dead();
        let cut = device.mapping_cut();
        let mapping_revision = device.mapping_revision();
        // Fast path: MRU slot 0 hits without loop or temporary SmallVec drop churn.
        if let Some(first) = cached.first()
            && first.matches_inputs(input, active_slots, device)
            && first.mappings_current_at(device, cut, mapping_revision)
        {
            let mut evicted_pkt = None;
            let mut cleared_guests: Vec<MaterializedGuestBank> = Vec::new();
            let mut dropped_uses: Vec<nvn::PhysicalInputs> = Vec::new();
            let mut dropped_resolved: Vec<Arc<windows::Resolved>> = Vec::new();
            let packet = THREAD_PUBLICATION.with(|cell| {
                let mut tl = cell.borrow_mut();
                tl.ensure_device(
                    device,
                    &mut cleared_guests,
                    &mut dropped_uses,
                    &mut dropped_resolved,
                );
                let empty_holes = tl.empty_holes();
                let empty_null_checks = tl.empty_null_checks();
                let ThreadPublication {
                    packets,
                    guest_banks,
                    windows,
                    spans,
                    ..
                } = &mut *tl;
                evicted_pkt = cache_thread_packet_in(packets, first.clone());
                first.materialize_with(
                    input,
                    shared_windows,
                    device,
                    cut,
                    mapping_revision,
                    Some(qualifier),
                    guest_banks,
                    windows,
                    spans,
                    &empty_holes,
                    &empty_null_checks,
                    &mut cleared_guests,
                    &mut dropped_uses,
                    &mut dropped_resolved,
                )
            });
            drop(evicted_pkt);
            drop(cleared_guests);
            drop(dropped_uses);
            drop(dropped_resolved);
            return packet;
        }
        let mut idx = 0;
        let hit = loop {
            if idx >= cached.len() {
                return None;
            }
            if cached[idx].matches_inputs(input, active_slots, device) {
                if cached[idx].mappings_current_at(device, cut, mapping_revision) {
                    break idx;
                }
                let _ = cached.remove(idx);
                continue;
            }
            if !cached[idx].is_live() {
                let _ = cached.remove(idx);
                continue;
            }
            idx += 1;
        };
        if hit != 0 {
            cached[..=hit].rotate_right(1);
        }
        let mut evicted_pkt = None;
        let mut cleared_guests: Vec<MaterializedGuestBank> = Vec::new();
        let mut dropped_uses: Vec<nvn::PhysicalInputs> = Vec::new();
        let mut dropped_resolved: Vec<Arc<windows::Resolved>> = Vec::new();
        let packet = THREAD_PUBLICATION.with(|cell| {
            let mut tl = cell.borrow_mut();
            tl.ensure_device(
                device,
                &mut cleared_guests,
                &mut dropped_uses,
                &mut dropped_resolved,
            );
            let empty_holes = tl.empty_holes();
            let empty_null_checks = tl.empty_null_checks();
            let ThreadPublication {
                packets,
                guest_banks,
                windows,
                spans,
                ..
            } = &mut *tl;
            evicted_pkt = cache_thread_packet_in(packets, cached[0].clone());
            cached[0].materialize_with(
                input,
                shared_windows,
                device,
                cut,
                mapping_revision,
                Some(qualifier),
                guest_banks,
                windows,
                spans,
                &empty_holes,
                &empty_null_checks,
                &mut cleared_guests,
                &mut dropped_uses,
                &mut dropped_resolved,
            )
        });
        drop(evicted_pkt);
        drop(cleared_guests);
        drop(dropped_uses);
        drop(dropped_resolved);
        packet
    }

    pub(in crate::graphics::guest_shaders) fn packet(
        &mut self,
        input: &PacketInputs<'_>,
        cache: &NativeCache,
        shared_templates: Option<&TemplateCache>,
        device: &mut Device,
    ) -> Result<Arc<StagePacket>, BootFault> {
        if let Some(packet) = self.try_cached_with(input, Some(&cache.windows), device) {
            return Ok(packet);
        }
        // `StageInvocation::packet` already checked `values.template.packets.try_materialize`
        // before acquiring `StageSite::publication`. `shared_templates` is used below to `remember`.
        let same_code = self
            .facts
            .as_ref()
            .is_some_and(|facts| facts.same_code(input, false));
        // Source/artifact compatibility is immutable. Reuse the original
        // template's admitted analysis for both bank footprints and indirect
        // mirrors. Current launch requirements still decide which physical words are needed.
        let compatible_reads = if same_code {
            self.facts.as_ref().unwrap().read_ranges.is_some()
        } else {
            input.analysis.native_constants == input.artifact.interface.constants
        };
        let scene = if same_code {
            Ok(self.facts.as_ref().unwrap().scene)
        } else {
            input.source.scene_postprocess_stage()
        };
        let driver_copy_words = input.driver_copy_words(
            scene.as_ref().map(|scene| *scene).map_err(|_| ()),
            compatible_reads.then_some(input.analysis.as_ref()),
        );
        let physical_driver_patch = input.physical_driver_patch(driver_copy_words);
        let mutable = physical_driver_patch.is_some() || input.patch_first_group;
        if !same_code {
            if self
                .facts
                .as_ref()
                .is_some_and(|facts| !Arc::ptr_eq(&facts.source, input.source))
            {
                // A C1 extent proves no identity across different sources.
                self.banks = std::array::from_fn(|_| banks::Binding::default());
            } else {
                // Source/artifact facts own the fixed-read proof.
                // Revoke its bank projections once at this actual mutation.
                self.banks
                    .iter_mut()
                    .for_each(banks::Binding::invalidate_reads);
            }
            let (fault_address, tagged) =
                device.fault_lane(&input.source.identity()).map_err(fault)?;
            self.facts = Some(Facts {
                source: input.source.clone(),
                artifact: input.artifact.clone(),
                diagnostic: false,
                scene: scene.map_err(fault)?,
                origin_reader: input.artifact.stage == n::Stage::Fragment
                    && input.source.original_identity().map_err(fault)? == scene::ORIGIN_SOURCE,
                stage: graphics::stage_flags(input.artifact.stage),
                fault: fault_address,
                tagged,
                prefixes: banks::read_prefixes(&input.artifact.interface.constants),
                read_ranges: compatible_reads.then(|| input.analysis.clone()),
            });
        }
        let facts = self.facts.as_ref().unwrap();
        let can_cache = !mutable && facts.scene.is_none() && !facts.origin_reader && !facts.tagged;
        let packet_proof = can_cache.then(|| MappingProof::capture(device));
        let mut groups: [nvn::PhysicalInputs; n::CBUF_COUNT + 3] = Default::default();
        let mut bank_uses = 0;
        let mut bank_holes: smallvec::SmallVec<[nvn::MapVacancy; 4]> = smallvec::SmallVec::new();
        let mut constants = [n::ConstantBank::default(); n::CBUF_COUNT];
        let mut scene_driver_use = None;
        let mut indirect_driver = None;
        let mut private_banks: smallvec::SmallVec<[banks::PrivateSpec; 2]> =
            smallvec::SmallVec::new();
        let mut guest_spans: smallvec::SmallVec<[banks::GuestSpanSpec; 4]> =
            smallvec::SmallVec::new();
        let mut transient_slices: smallvec::SmallVec<[PhysicalSlice; 4]> =
            smallvec::SmallVec::new();
        let mut dynamic_mask = 0u32;
        let active_slots = input
            .bank_plan
            .map_or((1 << n::CBUF_COUNT) - 1, |plan| plan.slots);
        let mut cached_banks = [CachedBank::Ignored; n::CBUF_COUNT];
        let mut active = active_slots;
        while active != 0 {
            let slot = active.trailing_zeros() as usize;
            active &= active - 1;
            let fixed_reads = if facts.tagged || facts.origin_reader {
                None
            } else {
                facts
                    .read_ranges
                    .as_ref()
                    .and_then(|analysis| analysis.constant_read_ranges[slot].as_ref())
            };
            let bank = self.banks[slot].bind(
                slot,
                input,
                cache,
                device,
                facts.scene.is_some(),
                facts.prefixes[slot],
                fixed_reads,
                if facts.tagged {
                    None
                } else {
                    facts.read_ranges.as_ref().map(|a| a.compute_group_reads)
                },
                physical_driver_patch,
            )?;
            constants[slot] = bank.constant;
            let has_private_slice = bank.private_slice.is_some();
            if (has_private_slice || bank.uses.iter().next().is_some())
                && slot == 0
                && facts.scene.is_some()
            {
                scene_driver_use = Some(bank_uses);
            }
            if let Some(spec) = bank.private_spec {
                dynamic_mask |= 1 << slot;
                if can_cache {
                    private_banks.push(spec);
                    cached_banks[slot] = CachedBank::Private;
                }
            } else if can_cache {
                cached_banks[slot] = match &input.operands.banks.banks[slot] {
                    Bank::Empty => CachedBank::Empty,
                    Bank::Guest(range) if range.address == 0 || range.size == 0 => {
                        CachedBank::Empty
                    }
                    Bank::Guest(range) => {
                        if let Some(span) = bank.guest_span {
                            dynamic_mask |= 1 << slot;
                            guest_spans.push(banks::GuestSpanSpec {
                                slot: slot as u8,
                                span,
                                native_prefix: facts.prefixes[slot],
                                fixed: fixed_reads.cloned(),
                            });
                            CachedBank::GuestSpan
                        } else {
                            CachedBank::GuestExact(*range)
                        }
                    }
                    Bank::Source { offset, len } => CachedBank::Source {
                        offset: *offset,
                        len: *len,
                    },
                    Bank::Bytes(_) if facts.prefixes[slot] == 0 => CachedBank::IgnoredBytes,
                    Bank::Bytes(_) => CachedBank::EmptyBytes,
                };
            }
            if let Some(slice) = bank.private_slice {
                bank_uses += 1;
                if can_cache {
                    transient_slices.push(slice);
                } else {
                    groups[slot] = nvn::PhysicalInputs::single(PhysicalUse {
                        range: slice,
                        write: false,
                        read_role: nvn::PhysicalReadRole::Uniform,
                    });
                }
            } else {
                bank_uses += bank.uses.len();
                groups[slot] = bank.uses;
            }
            bank_holes.extend(bank.holes.iter().cloned());
            indirect_driver = indirect_driver.or(bank.indirect);
        }
        let mut dynamic_uses: windows::DynamicUses = smallvec::SmallVec::new();
        let wants_ssbo_hints =
            !facts.tagged && facts.scene.is_none() && !input.analysis.ssbo_hint_slots.is_empty();
        let mut hint_buf = [std::mem::MaybeUninit::<u32>::uninit(); 16 * n::MEMORY_SPAN_WORDS];
        let mut hint_count = None;
        let (scene_windows, window_holes) = if can_cache {
            let window_holes = windows::resolve_dynamic(
                &input.operands.windows,
                Some(&cache.windows),
                device,
                &mut dynamic_uses,
                wants_ssbo_hints.then_some((
                    input.analysis.ssbo_hint_slots.as_slice(),
                    &mut hint_buf,
                    &mut hint_count,
                )),
            )?;
            (0..0, window_holes)
        } else {
            let windows = self
                .windows
                .bind(&input.operands.windows, &cache.windows, device)?;
            if wants_ssbo_hints {
                hint_count = pack_ssbo_hints(
                    &input.analysis.ssbo_hint_slots,
                    &windows.ssbo_dense,
                    &mut hint_buf,
                );
            }
            let window_start = bank_uses;
            let scene_windows = window_start..window_start + windows.uses.len();
            groups[n::CBUF_COUNT] = windows.uses.clone();
            (scene_windows, windows.holes.clone())
        };
        let (image, query, lookup_uses, null_checks) = self.lookup.bind(input, cache, device)?;
        groups[n::CBUF_COUNT + 1] = lookup_uses;
        let memory = (device.page_table_bda(), device.page_table_entries());
        let mut state = roots::state(constants, memory, image, query, facts.fault, input.words);
        let emit_immutable_root =
            device.generated_commands_enabled() && input.graphics_request.is_some() && can_cache;
        let (root, immutable_root) = if input.patch_first_group {
            if let Some(count) = hint_count {
                let hint_words = unsafe {
                    std::slice::from_raw_parts(
                        hint_buf.as_ptr().cast::<u32>(),
                        count as usize * n::MEMORY_SPAN_WORDS,
                    )
                };
                let slice =
                    nvn::DataPublication::publish_words_slice(device, hint_words).map_err(fault)?;
                state.hint_address = slice.address();
                state.hint_count = count;
                transient_slices.push(slice);
            }
            let root_words = state.words();
            (
                device
                    .draw_operand_data(&roots::words(root_words))
                    .map_err(fault)?,
                None,
            )
        } else if let Some(count) = hint_count {
            let root_words = state.words();
            let hint_words = unsafe {
                std::slice::from_raw_parts(
                    hint_buf.as_ptr().cast::<u32>(),
                    count as usize * n::MEMORY_SPAN_WORDS,
                )
            };
            if emit_immutable_root {
                let (slice, receipt) = nvn::DataPublication::publish_root_inline_with_hints(
                    device,
                    root_words,
                    hint_words,
                    n::ROOT_HINTS_WORD as usize,
                    n::ROOT_HINT_COUNT_WORD as usize,
                    count,
                )
                .map_err(fault)?;
                (slice, Some(receipt))
            } else {
                (
                    nvn::DataPublication::publish_root_with_hints(
                        device,
                        root_words,
                        hint_words,
                        n::ROOT_HINTS_WORD as usize,
                        n::ROOT_HINT_COUNT_WORD as usize,
                        count,
                    )
                    .map_err(fault)?,
                    None,
                )
            }
        } else if emit_immutable_root {
            let root_words = state.words();
            self.root.publish_root(device, root_words).map_err(fault)?
        } else {
            let root_words = state.words();
            (
                self.root
                    .publish_rows(device, std::slice::from_ref(&root_words), |words| *words)
                    .map_err(fault)?,
                None,
            )
        };
        if facts.tagged {
            eprintln!(
                "nvn.fault_packet source={} page_table={:#x} l1={} declared={:x?}",
                super::super::startup::hex(input.source.identity()),
                memory.0,
                memory.1,
                input.operands.windows
            );
        }
        let indirect_first_group = input
            .patch_first_group
            .then(|| root.slice(83 * 4, 4))
            .transpose()
            .map_err(fault)?;
        let address = root.address();
        let borrow_material_lookup = can_cache
            && input
                .material
                .cached_lookup_inputs(input.runtime_directory)
                .is_some();
        // Guarded NullSlot materials allocate fresh per-call `retained_private_data`
        // + `retained_constant` lookup slices. Keep them OUT of `CachedPacket::static_uses`
        // and `CachedPacket::null_checks` so dead `CachedPacket`s never pin upload_arena
        // ReBAR pages, and re-materialize the guarded lookup on hit when `!borrow_material_lookup`.
        let cache_packet = can_cache;
        let (static_uses, uses) = if cache_packet {
            // Join ONLY invariant physical uses (Source/GuestExact banks). Transient ReBAR
            // slices, dynamic GuestSpan banks, guard-free Material lookups, and declared
            // windows stay out of `static_uses` so dead `CachedPacket`s never pin VRAM pages.
            let lookup_uses = std::mem::take(&mut groups[n::CBUF_COUNT + 1]);
            let mut static_slots = active_slots & !dynamic_mask;
            let static_groups = std::iter::from_fn(|| {
                if static_slots == 0 {
                    return None;
                }
                let slot = static_slots.trailing_zeros() as usize;
                static_slots &= static_slots - 1;
                Some(std::mem::take(&mut groups[slot]))
            });
            if !lookup_uses.is_empty() {
                dynamic_uses.push(lookup_uses);
            }
            let static_uses = nvn::PhysicalInputs::join(static_groups);
            let mut dyn_guest_slots = active_slots & dynamic_mask;
            while dyn_guest_slots != 0 {
                let slot = dyn_guest_slots.trailing_zeros() as usize;
                dyn_guest_slots &= dyn_guest_slots - 1;
                let g = std::mem::take(&mut groups[slot]);
                if !g.is_empty() {
                    dynamic_uses.push(g);
                }
            }
            transient_slices.push(root);
            let uses = combine_uses(&static_uses, &mut dynamic_uses, &transient_slices);
            (Some(static_uses), uses)
        } else {
            groups[n::CBUF_COUNT + 2] = nvn::PhysicalInputs::single(PhysicalUse {
                range: root,
                write: false,
                read_role: nvn::PhysicalReadRole::Private,
            });
            let mut combined = nvn::PhysicalInputs::join(groups);
            if !dynamic_uses.is_empty() || !transient_slices.is_empty() {
                combined = combine_uses(&combined, &mut dynamic_uses, &transient_slices);
            }
            (None, combined)
        };
        let defer = input.runtime_directory
            && device.caps().partial_descriptors
            && !facts.origin_reader
            && facts.scene.is_none();
        let native = input.material.native(cache, device, defer)?;
        let qualifier = self.qualifier.bind(
            native.selector.as_ref(),
            input,
            &constants,
            device.page_table(),
        );
        let scene = facts.scene.map(|stage| {
            scene::Original::retain(
                stage,
                &input.operands.banks,
                state.clone(),
                scene_driver_use,
                scene_windows,
            )
        });
        let material = scene
            .as_ref()
            .and_then(|scene| scene.pack_overwrites(native.material.as_ref()?))
            .or_else(|| native.material.clone());
        let static_holes: Arc<[nvn::MapVacancy]> = if bank_holes.is_empty() {
            empty_holes()
        } else {
            bank_holes.sort_unstable_by_key(nvn::MapVacancy::identity);
            bank_holes.dedup_by_key(|hole| hole.identity());
            bank_holes.into_vec().into()
        };
        let holes = merge_holes(&static_holes, window_holes);
        let subgroup32 = crate::graphics::guest_shaders::startup::ShaderCaps::from(device.caps())
            .pins_subgroup32(facts.stage, input.artifact.local_size);
        let qualifier_recheck = can_cache
            && native.selector.as_ref().is_some_and(|selector| {
                let mut mask = selector.bank_mask();
                while mask != 0 {
                    let slot = mask.trailing_zeros() as usize;
                    mask &= mask - 1;
                    if !matches!(
                        cached_banks[slot],
                        CachedBank::Empty | CachedBank::Source { .. } | CachedBank::GuestExact(_)
                    ) {
                        return true;
                    }
                }
                false
            });
        if let Some(static_uses) = static_uses {
            let partial_descriptors = device.caps().partial_descriptors;
            let proof = packet_proof.unwrap();
            let key = template_key(
                Arc::as_ptr(input.source) as usize,
                Arc::as_ptr(input.material) as usize,
                Arc::as_ptr(input.artifact) as usize,
                active_slots,
                input.runtime_directory,
            );
            let mut base_state = state;
            base_state.hint_address = 0;
            base_state.hint_count = 0;
            let entry = Arc::new(CachedPacket {
                template_key: key,
                source: Arc::downgrade(input.source),
                active_slots,
                banks: cached_banks,
                material: Arc::downgrade(input.material),
                driver_patch: input.driver_patch,
                runtime_directory: input.runtime_directory,
                partial_descriptors,
                proof,
                null_checks: if borrow_material_lookup {
                    null_checks.clone()
                } else {
                    empty_null_checks()
                },
                holes: static_holes,
                artifact: input.artifact.clone(),
                defer_material: defer,
                selector: native.selector.clone(),
                qualifier: qualifier.clone(),
                qualifier_recheck,
                subgroup32,
                base_words: base_state.words(),
                base_state,
                static_uses,
                borrow_material_lookup,
                private_banks,
                guest_spans,
                emit_immutable_root,
            });
            if let Some(templates) = shared_templates {
                templates.remember(entry.clone());
            }
            cache_thread_packet(entry.clone());
            self.cached.retain(|old| old.is_live());
            if self.cached.len() >= CACHED_PACKET_LRU {
                self.cached.pop();
            }
            self.cached.insert(0, entry);
        }
        let packet = Arc::new(StagePacket {
            witnesses: input.witnesses.clone(),
            diagnostic_source: facts.tagged.then(|| Arc::new(input.source.identity())),
            null_checks,
            holes,
            artifact: input.artifact.clone(),
            graphics_request: input.graphics_request.cloned(),
            rate_selector: input.rate_selector,
            root: address,
            immutable_root,
            uses,
            layout: input.layout.clone(),
            material,
            qualifier,
            indirect_driver,
            driver_copy_words,
            indirect_first_group,
            subgroup32,
            scene,
            scene_origin_reader: facts.origin_reader,
        });
        Ok(packet)
    }
}
