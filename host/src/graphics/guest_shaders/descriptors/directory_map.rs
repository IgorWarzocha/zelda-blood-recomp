//! The immutable guest-handle map is independent of physical image views.
use super::*;
use std::collections::VecDeque;
mod resident;

pub(super) enum Block {
    Wide { rows: Arc<PackedRows>, binding: u32 },
    Inline { bytes: Vec<u8>, sampler: bool },
}

impl Block {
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

impl PartialEq for Block {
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
                },
                Self::Inline {
                    bytes: b,
                    sampler: sb,
                },
            ) => sa == sb && a == b,
            _ => false,
        }
    }
}

#[derive(PartialEq)]
pub(in crate::graphics::guest_shaders) struct DirectoryMap {
    blocks: Vec<Block>,
    bytes: usize,
    groups: Vec<(u32, u32)>,
}

impl DirectoryMap {
    pub(super) fn new(blocks: Vec<Block>, groups: Vec<(u32, u32)>) -> Self {
        Self {
            bytes: groups.len() * 16 + blocks.iter().map(Block::len).sum::<usize>(),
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
    referenced: bool,
}

#[derive(Default)]
struct SliceCache {
    entries: platform::fast_hash::FastHashMap<u64, smallvec::SmallVec<[CachedSlice; 1]>>,
    order: VecDeque<(u64, u64)>,
    next_id: u64,
    retained: usize,
}

impl SliceCache {
    fn hash_key(tag: u8, bytes: &[u8]) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = platform::fast_hash::FastHasher::default();
        tag.hash(&mut h);
        bytes.hash(&mut h);
        h.finish()
    }

    fn get_or_upload(
        &mut self,
        bytes: &[u8],
        device: &nvn::Preparation,
        budget: usize,
    ) -> Result<(nvn::PhysicalSlice, bool), BootFault> {
        self.get_or_upload_keyed(0, bytes, device, budget, || std::borrow::Cow::Borrowed(bytes))
    }

    fn get_or_upload_keyed<'a>(
        &mut self,
        tag: u8,
        key_bytes: &[u8],
        device: &nvn::Preparation,
        budget: usize,
        build_payload: impl FnOnce() -> std::borrow::Cow<'a, [u8]>,
    ) -> Result<(nvn::PhysicalSlice, bool), BootFault> {
        const MIN_CHARGE: usize = 256;
        let hash = Self::hash_key(tag, key_bytes);
        let mut stale_id = None;
        if let Some(bucket) = self.entries.get_mut(&hash)
            && let Some(pos) = bucket
                .iter()
                .position(|e| e.tag == tag && e.bytes.as_ref() == key_bytes)
        {
            if device.owns_physical(&bucket[pos].slice) {
                bucket[pos].referenced = true;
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
                if std::mem::take(&mut bucket[pos].referenced) {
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
                referenced: true,
            });
        }
        Ok((slice, false))
    }
}

#[derive(Default)]
pub(in crate::graphics::guest_shaders) struct Directories {
    maps: VecDeque<(DirectoryMap, nvn::PhysicalSlice)>,
    retained: usize,
    reused: u64,
    uploaded_bytes: u64,
    rows: resident::Rows,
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
            self.reused += 1;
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

    pub fn upload_segmented(
        &mut self,
        map: &DirectoryMap,
        device: &nvn::Preparation,
    ) -> Result<Option<(nvn::PhysicalSlice, Vec<nvn::PhysicalSlice>)>, BootFault> {
        const WIDE_DIRECT_MAX_ENTRIES: u64 = 1 << 20;
        const INLINE_DIRECT_MAX_ENTRIES: u64 = 65_536;
        const INLINE_BUDGET: usize = 4 * 1024 * 1024;
        const HEADER_BUDGET: usize = 8 * 1024 * 1024;

        if map.groups.is_empty() || map.blocks.len() != map.groups.len() {
            return Ok(None);
        }
        // Validate every group shape and direct-table span before uploading any
        // GPU slice. Unsupported or ultra-sparse spans keep the flat fallback.
        let mut ranges = Vec::with_capacity(map.groups.len());
        for (&(binding, count), block) in map.groups.iter().zip(&map.blocks) {
            if count == 0 || block.len() != count as usize * 16 {
                return Ok(None);
            }
            let range = match block {
                Block::Wide { rows, binding: old } => {
                    if *old != binding {
                        return Ok(None);
                    }
                    let Some(range) = rows.direct_table_range(WIDE_DIRECT_MAX_ENTRIES) else {
                        return Ok(None);
                    };
                    range
                }
                Block::Inline { bytes, .. } => {
                    let Some(range) = inline_direct_range(bytes, INLINE_DIRECT_MAX_ENTRIES) else {
                        return Ok(None);
                    };
                    range
                }
            };
            ranges.push(range);
        }
        let mut words = Vec::with_capacity((map.groups.len() + 1) * 16);
        words.extend(
            n::ImageMapSlice::prefix(map.groups.len() as u32)
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        let mut slices = Vec::with_capacity(map.groups.len());
        for (&(base_handle, table_len), block) in ranges.iter().zip(&map.blocks) {
            if table_len == 0 {
                words.extend(
                    n::ImageMapSlice {
                        base_handle: 0,
                        table_len: 0,
                        address: 0,
                    }
                    .words()
                    .into_iter()
                    .flat_map(u32::to_le_bytes),
                );
                continue;
            }
            let (slice, uploaded) = match block {
                Block::Wide { rows, .. } => {
                    self.rows.lend(rows, base_handle, table_len, device)?
                }
                Block::Inline { bytes, sampler } => {
                    let uploaded_len = table_len as u64 * if *sampler { 8 } else { 4 };
                    let (slice, hit) = self.inline_blocks.get_or_upload_keyed(
                        u8::from(*sampler),
                        bytes,
                        device,
                        INLINE_BUDGET,
                        || {
                            std::borrow::Cow::Owned(inline_direct_bytes(
                                bytes,
                                *sampler,
                                base_handle,
                                table_len,
                            ))
                        },
                    )?;
                    (slice, if hit { 0 } else { uploaded_len })
                }
            };
            self.uploaded_bytes += uploaded;
            words.extend(
                n::ImageMapSlice {
                    base_handle,
                    table_len,
                    address: slice.address(),
                }
                .words()
                .into_iter()
                .flat_map(u32::to_le_bytes),
            );
            slices.push(slice);
        }
        let (header, hit) = self.headers.get_or_upload(&words, device, HEADER_BUDGET)?;
        if hit {
            self.reused += 1;
        } else {
            self.uploaded_bytes += words.len() as u64;
            self.segmented_headers += 1;
            self.segmented_header_bytes += words.len() as u64;
        }
        Ok(Some((header, slices)))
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
        (self.reused, self.uploaded_bytes)
    }
}

fn inline_direct_range(bytes: &[u8], max_entries: u64) -> Option<(u32, u32)> {
    if bytes.is_empty() || !bytes.len().is_multiple_of(16) {
        return None;
    }
    let mut chunks = bytes.chunks_exact(16);
    let first_chunk = chunks.next()?;
    let min = u32::from_le_bytes(first_chunk[0..4].try_into().unwrap());
    if chunks.len() == 0 && min == u32::MAX {
        return Some((0, 0));
    }
    let mut prev = min;
    for chunk in chunks {
        let key = u32::from_le_bytes(chunk[0..4].try_into().unwrap());
        if key <= prev || key == u32::MAX {
            return None;
        }
        prev = key;
    }
    if min == u32::MAX {
        return None;
    }
    let span = u64::from(prev) - u64::from(min) + 1;
    (span <= max_entries).then_some((min, span as u32))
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
