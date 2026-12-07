//! The immutable guest-handle map is independent of physical image views.
use super::*;
use std::{
    collections::VecDeque,
    sync::{
        Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
mod resident;

const WIDE_DIRECT_MAX_ENTRIES: u64 = 1 << 20;
const INLINE_BUDGET: usize = 32 * 1024 * 1024;
const HEADER_BUDGET: usize = 8 * 1024 * 1024;
const WIDE_READ_BUDGET: usize = 64 * 1024 * 1024;
const WIDE_READ_MIN_CHARGE: usize = 16 * 1024;

pub(super) enum Block {
    Wide { rows: Arc<PackedRows>, binding: u32 },
    Inline { bytes: Vec<u8>, sampler: bool },
}

enum InlinePlan {
    Empty,
    Singleton {
        base: u32,
        tag: u8,
        key_hash: u64,
        payload: [u8; 8],
        payload_len: u8,
    },
    Direct {
        base: u32,
        len: u32,
        tag: u8,
        cache_key: smallvec::SmallVec<[u8; 32]>,
        key_hash: u64,
    },
    Compact {
        count: u32,
        payload: smallvec::SmallVec<[u8; 32]>,
        key_hash: u64,
    },
}

enum PreparedBlock {
    Wide {
        rows: Arc<PackedRows>,
        binding: u32,
    },
    Inline {
        bytes: Vec<u8>,
        sampler: bool,
        plan: Option<InlinePlan>,
        key_hash: u64,
    },
}

impl PreparedBlock {
    fn from_block(block: Block) -> Self {
        match block {
            Block::Wide { rows, binding } => Self::Wide { rows, binding },
            Block::Inline { bytes, sampler } => {
                let plan = build_inline_plan(&bytes, sampler);
                let key_hash = SliceCache::hash_key(u8::from(sampler), &bytes);
                Self::Inline {
                    bytes,
                    sampler,
                    plan,
                    key_hash,
                }
            }
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::Wide { rows, .. } => rows.len(),
            Self::Inline { bytes, .. } => bytes.len(),
        }
    }

    fn append(&self, out: &mut Vec<u8>) {
        match self {
            Self::Wide { rows, binding } => out.extend_from_slice(&rows.bytes(*binding)),
            Self::Inline { bytes, .. } => out.extend_from_slice(bytes),
        }
    }
}

impl PartialEq for PreparedBlock {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Wide {
                    rows: a,
                    binding: x,
                },
                Self::Wide {
                    rows: b,
                    binding: y,
                },
            ) => x == y && Arc::ptr_eq(a, b),
            (
                Self::Inline {
                    bytes: a,
                    sampler: sa,
                    key_hash: ha,
                    ..
                },
                Self::Inline {
                    bytes: b,
                    sampler: sb,
                    key_hash: hb,
                    ..
                },
            ) => sa == sb && ha == hb && a == b,
            _ => false,
        }
    }
}

#[derive(PartialEq)]
pub(in crate::graphics::guest_shaders) struct DirectoryMap {
    blocks: smallvec::SmallVec<[PreparedBlock; 8]>,
    bytes: usize,
    groups: smallvec::SmallVec<[(u32, u32); 8]>,
}

impl DirectoryMap {
    pub(super) fn new(
        blocks: smallvec::SmallVec<[Block; 8]>,
        groups: smallvec::SmallVec<[(u32, u32); 8]>,
    ) -> Self {
        let blocks: smallvec::SmallVec<[PreparedBlock; 8]> =
            blocks.into_iter().map(PreparedBlock::from_block).collect();
        Self {
            bytes: groups.len() * 16 + blocks.iter().map(PreparedBlock::len).sum::<usize>(),
            blocks,
            groups,
        }
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.bytes);
        // Only a legacy/private consumer needs binding-dependent flat headers.
        // The producer checked this sum before constructing the immutable map.
        let mut first = self.groups.len() as u32;
        let total = self.groups.iter().fold(first, |n, (_, count)| n + count);
        for &(binding, count) in &self.groups {
            let end = first + count;
            bytes.extend(
                n::ImageMapGroup {
                    binding,
                    first,
                    end,
                    total,
                }
                .words()
                .into_iter()
                .flat_map(u32::to_le_bytes),
            );
            first = end;
        }
        for block in &self.blocks {
            block.append(&mut bytes);
        }
        bytes
    }
}

struct CachedSlice {
    id: u64,
    tag: u8,
    bytes: Box<[u8]>,
    slice: nvn::PhysicalSlice,
    charge: usize,
    referenced: AtomicBool,
}

#[derive(Default)]
struct SliceCache {
    entries: platform::fast_hash::FastHashMap<u64, smallvec::SmallVec<[CachedSlice; 1]>>,
    order: VecDeque<(u64, u64)>,
    next_id: u64,
    retained: usize,
}

impl SliceCache {
    #[inline]
    fn hash_key(tag: u8, bytes: &[u8]) -> u64 {
        use std::hash::Hasher;
        let mut h = platform::fast_hash::FastHasher::default();
        h.write_u8(tag);
        h.write_usize(bytes.len());
        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            h.write_u64(u64::from_ne_bytes(chunk.try_into().unwrap()));
        }
        let rem = chunks.remainder();
        if !rem.is_empty() {
            let mut tail = [0u8; 8];
            tail[..rem.len()].copy_from_slice(rem);
            h.write_u64(u64::from_ne_bytes(tail));
        }
        h.finish()
    }

    fn get_read(
        &self,
        hash: u64,
        tag: u8,
        key_bytes: &[u8],
        device: &nvn::Preparation,
    ) -> Option<nvn::PhysicalSlice> {
        let bucket = self.entries.get(&hash)?;
        let entry = bucket
            .iter()
            .find(|e| e.tag == tag && e.bytes.as_ref() == key_bytes)?;
        if device.owns_physical(&entry.slice) {
            if !entry.referenced.load(Ordering::Relaxed) {
                entry.referenced.store(true, Ordering::Relaxed);
            }
            return Some(entry.slice.clone());
        }
        None
    }

    fn get_or_upload_hashed(
        &mut self,
        hash: u64,
        bytes: &[u8],
        device: &nvn::Preparation,
        budget: usize,
    ) -> Result<(nvn::PhysicalSlice, bool), BootFault> {
        self.get_or_upload_keyed_hashed(hash, 0, bytes, device, budget, || {
            std::borrow::Cow::Borrowed(bytes)
        })
    }

    fn get_or_upload_keyed_hashed<'a>(
        &mut self,
        hash: u64,
        tag: u8,
        key_bytes: &[u8],
        device: &nvn::Preparation,
        budget: usize,
        build_payload: impl FnOnce() -> std::borrow::Cow<'a, [u8]>,
    ) -> Result<(nvn::PhysicalSlice, bool), BootFault> {
        const MIN_CHARGE: usize = 256;
        let mut stale_id = None;
        if let Some(bucket) = self.entries.get_mut(&hash)
            && let Some(pos) = bucket
                .iter()
                .position(|e| e.tag == tag && e.bytes.as_ref() == key_bytes)
        {
            if device.owns_physical(&bucket[pos].slice) {
                if !bucket[pos].referenced.load(Ordering::Relaxed) {
                    bucket[pos].referenced.store(true, Ordering::Relaxed);
                }
                return Ok((bucket[pos].slice.clone(), true));
            }
            let old = bucket.swap_remove(pos);
            self.retained -= old.charge;
            stale_id = Some(old.id);
            if bucket.is_empty() {
                self.entries.remove(&hash);
            }
        }
        if let Some(old_id) = stale_id
            && let Some(at) = self
                .order
                .iter()
                .position(|&(h, id)| h == hash && id == old_id)
        {
            self.order.remove(at);
        }
        let payload = build_payload();
        let slice = device.retained_constant(payload.as_ref()).map_err(fault)?;
        let charge = payload.len().max(key_bytes.len()).max(MIN_CHARGE);
        if charge <= budget {
            while self.retained > budget - charge {
                let (old_hash, old_id) = self.order.pop_front().unwrap();
                let Some(bucket) = self.entries.get_mut(&old_hash) else {
                    continue;
                };
                let Some(pos) = bucket.iter().position(|e| e.id == old_id) else {
                    continue;
                };
                if bucket[pos].referenced.swap(false, Ordering::Relaxed) {
                    self.order.push_back((old_hash, old_id));
                    continue;
                }
                let old = bucket.swap_remove(pos);
                if bucket.is_empty() {
                    self.entries.remove(&old_hash);
                }
                self.retained -= old.charge;
            }
            let id = self.next_id;
            self.next_id = id.checked_add(1).expect("directory slice clock exhausted");
            self.retained += charge;
            self.order.push_back((hash, id));
            self.entries.entry(hash).or_default().push(CachedSlice {
                id,
                tag,
                bytes: key_bytes.into(),
                slice: slice.clone(),
                charge,
                referenced: AtomicBool::new(true),
            });
        }
        Ok((slice, false))
    }
}

struct WideReadEntry {
    id: u64,
    source: Weak<PackedRows>,
    keys: Arc<[u32]>,
    policies: Option<Arc<[u32]>>,
    direct_range: (u32, u32),
    slice: nvn::PhysicalSlice,
    charge: usize,
    referenced: AtomicBool,
}

/// Read-lock-friendly shadow index for `resident::Rows` so parallel workers hit
/// `Block::Wide` lookups under `RwLock::read` without scanning `PackedRows::keys`.
#[derive(Default)]
struct WideReadCache {
    entries: platform::fast_hash::FastHashMap<u64, smallvec::SmallVec<[WideReadEntry; 1]>>,
    order: VecDeque<(u64, u64)>,
    next_id: u64,
    bytes: usize,
}

impl WideReadCache {
    fn get_read(
        &self,
        rows: &Arc<PackedRows>,
        device: &nvn::Preparation,
    ) -> Option<((u32, u32), nvn::PhysicalSlice)> {
        let bucket = self.entries.get(&rows.hash)?;
        let rows_ptr = Arc::as_ptr(rows);
        let entry = bucket.iter().find(|entry| {
            entry.source.as_ptr() == rows_ptr
                || rows.same_content(&entry.keys, entry.policies.as_ref())
        })?;
        if device.owns_physical(&entry.slice) {
            if !entry.referenced.load(Ordering::Relaxed) {
                entry.referenced.store(true, Ordering::Relaxed);
            }
            return Some((entry.direct_range, entry.slice.clone()));
        }
        None
    }

    fn remember(
        &mut self,
        rows: &Arc<PackedRows>,
        direct_range: (u32, u32),
        slice: &nvn::PhysicalSlice,
    ) {
        let hash = rows.hash;
        let rows_ptr = Arc::as_ptr(rows);
        let charge = (slice.size() as usize).max(WIDE_READ_MIN_CHARGE);
        if let Some(bucket) = self.entries.get_mut(&hash)
            && let Some(pos) = bucket.iter().position(|entry| {
                entry.source.as_ptr() == rows_ptr
                    || rows.same_content(&entry.keys, entry.policies.as_ref())
            })
        {
            let entry = &mut bucket[pos];
            if entry.source.as_ptr() != rows_ptr {
                entry.source = Arc::downgrade(rows);
                entry.keys = rows.keys.clone();
                entry.policies = rows.policies.clone();
            }
            entry.direct_range = direct_range;
            self.bytes = self.bytes - entry.charge + charge;
            entry.charge = charge;
            entry.slice = slice.clone();
            entry.referenced.store(true, Ordering::Relaxed);
            return;
        }
        if charge > WIDE_READ_BUDGET {
            return;
        }
        while self.bytes > WIDE_READ_BUDGET - charge {
            let Some((old_hash, old_id)) = self.order.pop_front() else {
                break;
            };
            let Some(bucket) = self.entries.get_mut(&old_hash) else {
                continue;
            };
            let Some(pos) = bucket.iter().position(|entry| entry.id == old_id) else {
                continue;
            };
            let live = bucket[pos].source.strong_count() != 0;
            if bucket[pos].referenced.swap(false, Ordering::Relaxed) && live {
                self.order.push_back((old_hash, old_id));
                continue;
            }
            let old = bucket.swap_remove(pos);
            if bucket.is_empty() {
                self.entries.remove(&old_hash);
            }
            self.bytes -= old.charge;
        }
        let id = self.next_id;
        self.next_id = id.checked_add(1).expect("wide read clock exhausted");
        self.bytes += charge;
        self.order.push_back((hash, id));
        self.entries.entry(hash).or_default().push(WideReadEntry {
            id,
            source: Arc::downgrade(rows),
            keys: rows.keys.clone(),
            policies: rows.policies.clone(),
            direct_range,
            slice: slice.clone(),
            charge,
            referenced: AtomicBool::new(true),
        });
    }
}

#[inline]
fn push_words(out: &mut smallvec::SmallVec<[u8; 256]>, words: [u32; 4]) {
    for word in words {
        out.extend_from_slice(&word.to_le_bytes());
    }
}

#[derive(Default)]
pub(in crate::graphics::guest_shaders) struct Directories {
    maps: VecDeque<(DirectoryMap, nvn::PhysicalSlice)>,
    retained: usize,
    reused: AtomicU64,
    uploaded_bytes: u64,
    rows: resident::Rows,
    wide_rows: WideReadCache,
    inline_blocks: SliceCache,
    headers: SliceCache,
    segmented_headers: u64,
    segmented_header_bytes: u64,
}

impl Directories {
    pub fn upload(
        &mut self,
        map: DirectoryMap,
        device: &nvn::Preparation,
    ) -> Result<Option<nvn::PhysicalSlice>, BootFault> {
        const RETAINED_BYTES: usize = 8 * 1024 * 1024;
        const MIN_BYTES: usize = 16 * 1024;

        if map.bytes == 0 {
            return Ok(None);
        }
        if let Some(index) = self
            .maps
            .iter()
            .position(|(old, slice)| *old == map && device.owns_physical(slice))
        {
            let entry = self.maps.remove(index).unwrap();
            let hit = entry.1.clone();
            self.maps.push_front(entry);
            *self.reused.get_mut() += 1;
            return Ok(Some(hit));
        }
        let slice = device.retained_constant(&map.bytes()).map_err(fault)?;
        self.uploaded_bytes += map.bytes as u64;
        let charge = map.bytes.max(MIN_BYTES);
        if charge <= RETAINED_BYTES {
            while self.retained > RETAINED_BYTES - charge {
                let (old, _) = self.maps.pop_back().unwrap();
                self.retained -= old.bytes.max(MIN_BYTES);
            }
            self.retained += charge;
            self.maps.push_front((map, slice.clone()));
        }
        Ok(Some(slice))
    }

    /// Lock-free-for-readers fast path under `RwLock::read`:
    /// - `Some(Some((header, slices)))`: complete cache hit without taking a write lock.
    /// - `Some(None)`: map shape is unsupported for segmented upload (use flat fallback).
    /// - `None`: cache miss (caller should upgrade to write lock and call `upload_segmented`).
    pub fn try_upload_segmented(
        &self,
        map: &DirectoryMap,
        device: &nvn::Preparation,
    ) -> Option<Option<(nvn::PhysicalSlice, Vec<nvn::PhysicalSlice>)>> {
        if map.groups.is_empty() || map.blocks.len() != map.groups.len() {
            return Some(None);
        }
        for (&(binding, count), block) in map.groups.iter().zip(&map.blocks) {
            if count == 0 || block.len() != count as usize * 16 {
                return Some(None);
            }
            match block {
                PreparedBlock::Wide { binding: old, .. } => {
                    if *old != binding {
                        return Some(None);
                    }
                }
                PreparedBlock::Inline { plan, .. } => {
                    if plan.is_none() {
                        return Some(None);
                    }
                }
            }
        }
        let mut words: smallvec::SmallVec<[u8; 256]> =
            smallvec::SmallVec::with_capacity((map.groups.len() + 1) * 16);
        push_words(
            &mut words,
            n::ImageMapSlice::prefix(map.groups.len() as u32),
        );
        let mut slices: smallvec::SmallVec<[nvn::PhysicalSlice; 8]> = smallvec::SmallVec::new();
        for block in &map.blocks {
            match block {
                PreparedBlock::Wide { rows, .. } => {
                    if rows.keys.is_empty() || rows.keys.as_ref() == [u32::MAX] {
                        push_words(
                            &mut words,
                            n::ImageMapSlice {
                                base_handle: 0,
                                table_len: 0,
                                address: 0,
                            }
                            .words(),
                        );
                        continue;
                    }
                    let ((base_handle, table_len), slice) =
                        self.wide_rows.get_read(rows, device)?;
                    push_words(
                        &mut words,
                        n::ImageMapSlice {
                            base_handle,
                            table_len,
                            address: slice.address(),
                        }
                        .words(),
                    );
                    slices.push(slice);
                }
                PreparedBlock::Inline { plan, .. } => match plan.as_ref().unwrap() {
                    InlinePlan::Empty => {
                        push_words(
                            &mut words,
                            n::ImageMapSlice {
                                base_handle: 0,
                                table_len: 0,
                                address: 0,
                            }
                            .words(),
                        );
                    }
                    InlinePlan::Singleton {
                        base,
                        tag,
                        key_hash,
                        payload,
                        payload_len,
                    } => {
                        let key_slice = &payload[..usize::from(*payload_len)];
                        let slice = self
                            .inline_blocks
                            .get_read(*key_hash, *tag, key_slice, device)?;
                        push_words(
                            &mut words,
                            n::ImageMapSlice {
                                base_handle: *base,
                                table_len: 1,
                                address: slice.address(),
                            }
                            .words(),
                        );
                        slices.push(slice);
                    }
                    InlinePlan::Direct {
                        base,
                        len,
                        tag,
                        cache_key,
                        key_hash,
                    } => {
                        let slice = self
                            .inline_blocks
                            .get_read(*key_hash, *tag, cache_key, device)?;
                        push_words(
                            &mut words,
                            n::ImageMapSlice {
                                base_handle: *base,
                                table_len: *len,
                                address: slice.address(),
                            }
                            .words(),
                        );
                        slices.push(slice);
                    }
                    InlinePlan::Compact {
                        count,
                        payload,
                        key_hash,
                    } => {
                        let slice = self.inline_blocks.get_read(*key_hash, 2, payload, device)?;
                        push_words(
                            &mut words,
                            n::ImageMapSlice {
                                base_handle: 0,
                                table_len: n::ImageMapSlice::MODE_COMPACT | *count,
                                address: slice.address(),
                            }
                            .words(),
                        );
                        slices.push(slice);
                    }
                },
            }
        }
        let header_hash = SliceCache::hash_key(0, &words);
        let header = self.headers.get_read(header_hash, 0, &words, device)?;
        self.reused.fetch_add(1, Ordering::Relaxed);
        Some(Some((header, slices.into_vec())))
    }

    pub fn upload_segmented(
        &mut self,
        map: &DirectoryMap,
        device: &nvn::Preparation,
    ) -> Result<Option<(nvn::PhysicalSlice, Vec<nvn::PhysicalSlice>)>, BootFault> {
        if map.groups.is_empty() || map.blocks.len() != map.groups.len() {
            return Ok(None);
        }
        // Validate every group shape before uploading any GPU slice.
        let mut wide_ranges: smallvec::SmallVec<[Option<(u32, u32)>; 8]> =
            smallvec::SmallVec::with_capacity(map.groups.len());
        for (&(binding, count), block) in map.groups.iter().zip(&map.blocks) {
            if count == 0 || block.len() != count as usize * 16 {
                return Ok(None);
            }
            match block {
                PreparedBlock::Wide { rows, binding: old } => {
                    if *old != binding {
                        return Ok(None);
                    }
                    let range = if let Some((range, _)) = self.wide_rows.get_read(rows, device) {
                        range
                    } else {
                        let Some(range) = rows.direct_table_range(WIDE_DIRECT_MAX_ENTRIES) else {
                            return Ok(None);
                        };
                        range
                    };
                    wide_ranges.push(Some(range));
                }
                PreparedBlock::Inline { plan, .. } => {
                    if plan.is_none() {
                        return Ok(None);
                    }
                    wide_ranges.push(None);
                }
            }
        }
        let mut words: smallvec::SmallVec<[u8; 256]> =
            smallvec::SmallVec::with_capacity((map.groups.len() + 1) * 16);
        push_words(
            &mut words,
            n::ImageMapSlice::prefix(map.groups.len() as u32),
        );
        let mut slices: smallvec::SmallVec<[nvn::PhysicalSlice; 8]> =
            smallvec::SmallVec::with_capacity(map.groups.len());
        for (wide_range, block) in wide_ranges.iter().zip(&map.blocks) {
            match block {
                PreparedBlock::Wide { rows, .. } => {
                    let (base_handle, table_len) = wide_range.unwrap();
                    if table_len == 0 {
                        push_words(
                            &mut words,
                            n::ImageMapSlice {
                                base_handle: 0,
                                table_len: 0,
                                address: 0,
                            }
                            .words(),
                        );
                        continue;
                    }
                    let (slice, uploaded) = self.rows.lend(rows, base_handle, table_len, device)?;
                    self.wide_rows
                        .remember(rows, (base_handle, table_len), &slice);
                    self.uploaded_bytes += uploaded;
                    push_words(
                        &mut words,
                        n::ImageMapSlice {
                            base_handle,
                            table_len,
                            address: slice.address(),
                        }
                        .words(),
                    );
                    slices.push(slice);
                }
                PreparedBlock::Inline {
                    bytes,
                    sampler,
                    plan,
                    ..
                } => match plan.as_ref().unwrap() {
                    InlinePlan::Empty => {
                        push_words(
                            &mut words,
                            n::ImageMapSlice {
                                base_handle: 0,
                                table_len: 0,
                                address: 0,
                            }
                            .words(),
                        );
                    }
                    InlinePlan::Singleton {
                        base,
                        tag,
                        key_hash,
                        payload,
                        payload_len,
                    } => {
                        let key_slice = &payload[..usize::from(*payload_len)];
                        let (slice, hit) = self.inline_blocks.get_or_upload_keyed_hashed(
                            *key_hash,
                            *tag,
                            key_slice,
                            device,
                            INLINE_BUDGET,
                            || std::borrow::Cow::Borrowed(key_slice),
                        )?;
                        if !hit {
                            self.uploaded_bytes += u64::from(*payload_len);
                        }
                        push_words(
                            &mut words,
                            n::ImageMapSlice {
                                base_handle: *base,
                                table_len: 1,
                                address: slice.address(),
                            }
                            .words(),
                        );
                        slices.push(slice);
                    }
                    InlinePlan::Direct {
                        base,
                        len,
                        tag,
                        cache_key,
                        key_hash,
                    } => {
                        let uploaded_len = u64::from(*len) * if *sampler { 8 } else { 4 };
                        let (slice, hit) = self.inline_blocks.get_or_upload_keyed_hashed(
                            *key_hash,
                            *tag,
                            cache_key,
                            device,
                            INLINE_BUDGET,
                            || {
                                std::borrow::Cow::Owned(inline_direct_bytes(
                                    bytes, *sampler, *base, *len,
                                ))
                            },
                        )?;
                        if !hit {
                            self.uploaded_bytes += uploaded_len;
                        }
                        push_words(
                            &mut words,
                            n::ImageMapSlice {
                                base_handle: *base,
                                table_len: *len,
                                address: slice.address(),
                            }
                            .words(),
                        );
                        slices.push(slice);
                    }
                    InlinePlan::Compact {
                        count,
                        payload,
                        key_hash,
                    } => {
                        let (slice, hit) = self.inline_blocks.get_or_upload_keyed_hashed(
                            *key_hash,
                            2,
                            payload,
                            device,
                            INLINE_BUDGET,
                            || std::borrow::Cow::Borrowed(payload.as_slice()),
                        )?;
                        if !hit {
                            self.uploaded_bytes += payload.len() as u64;
                        }
                        push_words(
                            &mut words,
                            n::ImageMapSlice {
                                base_handle: 0,
                                table_len: n::ImageMapSlice::MODE_COMPACT | *count,
                                address: slice.address(),
                            }
                            .words(),
                        );
                        slices.push(slice);
                    }
                },
            }
        }
        let header_hash = SliceCache::hash_key(0, &words);
        let (header, hit) =
            self.headers
                .get_or_upload_hashed(header_hash, &words, device, HEADER_BUDGET)?;
        if hit {
            *self.reused.get_mut() += 1;
        } else {
            self.uploaded_bytes += words.len() as u64;
            self.segmented_headers += 1;
            self.segmented_header_bytes += words.len() as u64;
        }
        Ok(Some((header, slices.into_vec())))
    }

    pub fn upload_segmented_header_template(
        &mut self,
        map: &DirectoryMap,
        null_groups: &[usize],
        device: &nvn::Preparation,
    ) -> Result<Option<(Vec<u8>, Vec<nvn::PhysicalSlice>)>, BootFault> {
        if map.groups.is_empty() || map.blocks.len() != map.groups.len() {
            return Ok(None);
        }
        let mut wide_ranges: smallvec::SmallVec<[Option<(u32, u32)>; 8]> =
            smallvec::SmallVec::with_capacity(map.groups.len());
        for (idx, (&(binding, count), block)) in map.groups.iter().zip(&map.blocks).enumerate() {
            if null_groups.contains(&idx) {
                wide_ranges.push(Some((0, 1)));
                continue;
            }
            if count == 0 || block.len() != count as usize * 16 {
                return Ok(None);
            }
            match block {
                PreparedBlock::Wide { rows, binding: old } => {
                    if *old != binding {
                        return Ok(None);
                    }
                    let range = if let Some((range, _)) = self.wide_rows.get_read(rows, device) {
                        range
                    } else {
                        let Some(range) = rows.direct_table_range(WIDE_DIRECT_MAX_ENTRIES) else {
                            return Ok(None);
                        };
                        range
                    };
                    wide_ranges.push(Some(range));
                }
                PreparedBlock::Inline { plan, .. } => {
                    if plan.is_none() {
                        return Ok(None);
                    }
                    wide_ranges.push(None);
                }
            }
        }
        let mut words: smallvec::SmallVec<[u8; 256]> =
            smallvec::SmallVec::with_capacity((map.groups.len() + 1) * 16);
        push_words(
            &mut words,
            n::ImageMapSlice::prefix(map.groups.len() as u32),
        );
        let mut slices: smallvec::SmallVec<[nvn::PhysicalSlice; 8]> =
            smallvec::SmallVec::with_capacity(map.groups.len());
        for (idx, (wide_range, block)) in wide_ranges.iter().zip(&map.blocks).enumerate() {
            if null_groups.contains(&idx) {
                push_words(
                    &mut words,
                    n::ImageMapSlice {
                        base_handle: 0,
                        table_len: 0,
                        address: 0,
                    }
                    .words(),
                );
                continue;
            }
            match block {
                PreparedBlock::Wide { rows, .. } => {
                    let (base_handle, table_len) = wide_range.unwrap();
                    if table_len == 0 {
                        push_words(
                            &mut words,
                            n::ImageMapSlice {
                                base_handle: 0,
                                table_len: 0,
                                address: 0,
                            }
                            .words(),
                        );
                        continue;
                    }
                    let (slice, uploaded) = self.rows.lend(rows, base_handle, table_len, device)?;
                    self.wide_rows
                        .remember(rows, (base_handle, table_len), &slice);
                    self.uploaded_bytes += uploaded;
                    push_words(
                        &mut words,
                        n::ImageMapSlice {
                            base_handle,
                            table_len,
                            address: slice.address(),
                        }
                        .words(),
                    );
                    slices.push(slice);
                }
                PreparedBlock::Inline {
                    bytes,
                    sampler,
                    plan,
                    ..
                } => match plan.as_ref().unwrap() {
                    InlinePlan::Empty => {
                        push_words(
                            &mut words,
                            n::ImageMapSlice {
                                base_handle: 0,
                                table_len: 0,
                                address: 0,
                            }
                            .words(),
                        );
                    }
                    InlinePlan::Singleton {
                        base,
                        tag,
                        key_hash,
                        payload,
                        payload_len,
                    } => {
                        let key_slice = &payload[..usize::from(*payload_len)];
                        let (slice, hit) = self.inline_blocks.get_or_upload_keyed_hashed(
                            *key_hash,
                            *tag,
                            key_slice,
                            device,
                            INLINE_BUDGET,
                            || std::borrow::Cow::Borrowed(key_slice),
                        )?;
                        if !hit {
                            self.uploaded_bytes += u64::from(*payload_len);
                        }
                        push_words(
                            &mut words,
                            n::ImageMapSlice {
                                base_handle: *base,
                                table_len: 1,
                                address: slice.address(),
                            }
                            .words(),
                        );
                        slices.push(slice);
                    }
                    InlinePlan::Direct {
                        base,
                        len,
                        tag,
                        cache_key,
                        key_hash,
                    } => {
                        let uploaded_len = u64::from(*len) * if *sampler { 8 } else { 4 };
                        let (slice, hit) = self.inline_blocks.get_or_upload_keyed_hashed(
                            *key_hash,
                            *tag,
                            cache_key,
                            device,
                            INLINE_BUDGET,
                            || {
                                std::borrow::Cow::Owned(inline_direct_bytes(
                                    bytes, *sampler, *base, *len,
                                ))
                            },
                        )?;
                        if !hit {
                            self.uploaded_bytes += uploaded_len;
                        }
                        push_words(
                            &mut words,
                            n::ImageMapSlice {
                                base_handle: *base,
                                table_len: *len,
                                address: slice.address(),
                            }
                            .words(),
                        );
                        slices.push(slice);
                    }
                    InlinePlan::Compact {
                        count,
                        payload,
                        key_hash,
                    } => {
                        let (slice, hit) = self.inline_blocks.get_or_upload_keyed_hashed(
                            *key_hash,
                            2,
                            payload,
                            device,
                            INLINE_BUDGET,
                            || std::borrow::Cow::Borrowed(payload.as_slice()),
                        )?;
                        if !hit {
                            self.uploaded_bytes += payload.len() as u64;
                        }
                        push_words(
                            &mut words,
                            n::ImageMapSlice {
                                base_handle: 0,
                                table_len: n::ImageMapSlice::MODE_COMPACT | *count,
                                address: slice.address(),
                            }
                            .words(),
                        );
                        slices.push(slice);
                    }
                },
            }
        }
        Ok(Some((words.into_vec(), slices.into_vec())))
    }

    pub fn resident_totals(&self) -> impl std::fmt::Display + '_ {
        struct Display<'a>(&'a Directories);
        impl std::fmt::Display for Display<'_> {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(
                    f,
                    "directory_segmented_headers={} directory_segmented_header_bytes={} {}",
                    self.0.segmented_headers, self.0.segmented_header_bytes, self.0.rows
                )
            }
        }
        Display(self)
    }

    pub fn totals(&self) -> (u64, u64) {
        (self.reused.load(Ordering::Relaxed), self.uploaded_bytes)
    }
}

fn build_inline_plan(bytes: &[u8], sampler: bool) -> Option<InlinePlan> {
    if bytes.is_empty() || !bytes.len().is_multiple_of(16) {
        return None;
    }
    let count = bytes.len() / 16;
    let first_chunk = &bytes[0..16];
    let min = u32::from_le_bytes(first_chunk[0..4].try_into().unwrap());
    if count == 1 {
        if min == u32::MAX {
            return Some(InlinePlan::Empty);
        }
        // Singletons share one tiny direct table (4 bytes `[elem]` for images,
        // 8 bytes `[elem, policy]` for samplers) across all handles, eliminating
        // `MODE_SINGLETON` branches in every shader TEX site at ~200 B total VRAM.
        let mut payload = [0u8; 8];
        payload[0..4].copy_from_slice(&first_chunk[8..12]);
        let payload_len = if sampler {
            payload[4..8].copy_from_slice(&first_chunk[12..16]);
            8u8
        } else {
            4u8
        };
        let tag = 4 + u8::from(sampler);
        let key_hash = SliceCache::hash_key(tag, &payload[..usize::from(payload_len)]);
        return Some(InlinePlan::Singleton {
            base: min,
            tag,
            key_hash,
            payload,
            payload_len,
        });
    }
    if min == u32::MAX || count as u32 > n::ImageMapSlice::LEN_MASK {
        return None;
    }
    let mut prev = 0u32;
    let mut dense_elems = true;
    let mut compact: smallvec::SmallVec<[u8; 32]> =
        smallvec::SmallVec::with_capacity(count * if sampler { 8 } else { 4 });
    for (idx, chunk) in bytes.chunks_exact(16).enumerate() {
        let key = u32::from_le_bytes(chunk[0..4].try_into().unwrap());
        let elem = u32::from_le_bytes(chunk[8..12].try_into().unwrap());
        if key == u32::MAX || (idx > 0 && key <= prev) {
            return None;
        }
        dense_elems &= elem == idx as u32;
        prev = key;
        compact.extend_from_slice(&chunk[0..4]);
        if sampler {
            compact.extend_from_slice(&chunk[12..16]);
        }
    }
    let span = u64::from(prev) - u64::from(min) + 1;
    let dense_limit = if sampler {
        WIDE_DIRECT_MAX_ENTRIES
    } else {
        (count as u64 * 4).max(256)
    };
    if span <= dense_limit {
        let (tag, cache_key) = if dense_elems {
            (u8::from(sampler), compact)
        } else {
            let mut full: smallvec::SmallVec<[u8; 32]> =
                smallvec::SmallVec::with_capacity(count * if sampler { 12 } else { 8 });
            for chunk in bytes.chunks_exact(16) {
                full.extend_from_slice(&chunk[0..4]);
                full.extend_from_slice(&chunk[8..12]);
                if sampler {
                    full.extend_from_slice(&chunk[12..16]);
                }
            }
            (6 + u8::from(sampler), full)
        };
        let key_hash = SliceCache::hash_key(tag, &cache_key);
        Some(InlinePlan::Direct {
            base: min,
            len: span as u32,
            tag,
            cache_key,
            key_hash,
        })
    } else if dense_elems && !sampler {
        let key_hash = SliceCache::hash_key(2, &compact);
        Some(InlinePlan::Compact {
            count: count as u32,
            payload: compact,
            key_hash,
        })
    } else {
        None
    }
}

fn inline_direct_bytes(bytes: &[u8], sampler: bool, base: u32, len: u32) -> Vec<u8> {
    let len = len as usize;
    if sampler {
        let mut out = vec![0xffu8; len * 8];
        for chunk in bytes.chunks_exact(16) {
            let key = u32::from_le_bytes(chunk[0..4].try_into().unwrap());
            let at = (key - base) as usize * 8;
            out[at..at + 4].copy_from_slice(&chunk[8..12]);
            out[at + 4..at + 8].copy_from_slice(&chunk[12..16]);
        }
        out
    } else {
        let mut out = vec![0xffu8; len * 4];
        for chunk in bytes.chunks_exact(16) {
            let key = u32::from_le_bytes(chunk[0..4].try_into().unwrap());
            let at = (key - base) as usize * 4;
            out[at..at + 4].copy_from_slice(&chunk[8..12]);
        }
        out
    }
}
