//! Logical bytes requiring prior contents, and bytes possibly written, at list sealing.
use crate::hazards::Ranges;
use crate::physical::InputGroup;
use platform::fast_hash::FastHashMap;
use std::{
    cell::RefCell,
    sync::{Arc, Weak},
};

const MAX_RECYCLED_GROUPS_CAP: usize = 2048;

std::thread_local! {
    static GROUPS_POOL: RefCell<Option<FastHashMap<usize, Weak<InputGroup>>>> = const { RefCell::new(None) };
}

fn take_groups_map() -> FastHashMap<usize, Weak<InputGroup>> {
    GROUPS_POOL
        .try_with(|cell| cell.borrow_mut().take())
        .ok()
        .flatten()
        .unwrap_or_default()
}

fn recycle_groups_map(mut map: FastHashMap<usize, Weak<InputGroup>>) {
    let cap = map.capacity();
    if cap == 0 || cap > MAX_RECYCLED_GROUPS_CAP {
        return;
    }
    map.clear();
    let _ = GROUPS_POOL.try_with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.as_ref().is_none_or(|old| old.capacity() < cap) {
            *slot = Some(map);
        }
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BufferAccess {
    pub address: u64,
    pub size: u64,
    pub read: bool,
    pub write: bool,
}

#[derive(Default)]
pub(crate) struct Footprint {
    input: Vec<(u64, u64)>,
    writes: Vec<(u64, u64)>,
    input_compact: usize,
    writes_compact: usize,
    overwritten: Ranges,
    groups: FastHashMap<usize, Weak<InputGroup>>,
    recent_groups: [usize; 32],
}

#[inline]
fn group_cache_slot(key: usize) -> usize {
    (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> (usize::BITS - 5)) as usize
}

#[inline]
fn append_coalesced_ranges(dst: &mut Vec<(u64, u64)>, compact: &mut usize, src: &[(u64, u64)]) {
    if src.is_empty() {
        return;
    }
    if dst.is_empty() {
        dst.extend_from_slice(src);
        return;
    }
    if dst.len() >= src.len() && &dst[dst.len() - src.len()..] == src {
        return;
    }
    let first = src[0];
    if let Some(last) = dst.last_mut()
        && first.0 <= last.1
        && first.1 >= last.0
    {
        if first.0 < last.0 {
            last.0 = first.0;
        }
        if first.1 > last.1 {
            last.1 = first.1;
        }
        if src.len() > 1 {
            dst.extend_from_slice(&src[1..]);
        }
    } else {
        dst.extend_from_slice(src);
    }
    if dst.len() >= (*compact).max(4096) {
        coalesce(dst);
        *compact = dst.len().saturating_mul(2).max(4096);
    }
}

impl Footprint {
    pub(crate) fn new_recording() -> Self {
        Self {
            groups: take_groups_map(),
            ..Self::default()
        }
    }

    /// Detach the accumulated ranges into a coalesced piece while keeping the
    /// live `groups` hash table allocation warm for the next piece.
    pub(crate) fn take_piece(&mut self) -> Self {
        let mut input = std::mem::take(&mut self.input);
        let mut writes = std::mem::take(&mut self.writes);
        let overwritten = std::mem::take(&mut self.overwritten);
        self.input_compact = 0;
        self.writes_compact = 0;
        self.groups.clear();
        self.recent_groups = [0; 32];
        coalesce(&mut input);
        coalesce(&mut writes);
        Self {
            input,
            writes,
            input_compact: 0,
            writes_compact: 0,
            overwritten,
            groups: FastHashMap::default(),
            recent_groups: [0; 32],
        }
    }

    #[inline]
    pub(crate) fn piece_counts(&self) -> (usize, usize) {
        (self.input.len(), self.writes.len())
    }

    #[inline]
    pub(crate) fn reserve_pieces(&mut self, input: usize, writes: usize) {
        if input != 0 {
            self.input.reserve(input.min(4096));
        }
        if writes != 0 {
            self.writes.reserve(writes.min(4096));
        }
    }

    /// A piece describes reads before its own complete overwrites. Apply the
    /// surviving predecessor's overwrites before adding its exact inputs.
    pub(crate) fn append_piece(&mut self, piece: &Self) {
        if !piece.input.is_empty() {
            if self.overwritten.is_empty() {
                append_coalesced_ranges(&mut self.input, &mut self.input_compact, &piece.input);
            } else {
                self.input.reserve(piece.input.len());
                self.overwritten.gaps_sorted(&piece.input, |a, b| {
                    push_range(&mut self.input, &mut self.input_compact, a, b);
                });
            }
        }
        if !piece.writes.is_empty() {
            append_coalesced_ranges(&mut self.writes, &mut self.writes_compact, &piece.writes);
        }
        if !piece.overwritten.is_empty() {
            for range in piece.overwritten.ranges() {
                self.overwritten.insert(range.start, range.end);
            }
        }
    }

    #[inline]
    pub(crate) fn has_group(&mut self, group: &Arc<InputGroup>) -> bool {
        let key = Arc::as_ptr(group) as usize;
        let slot = group_cache_slot(key);
        if self.recent_groups[slot] == key {
            return true;
        }
        if !self.groups.is_empty() && self.groups.contains_key(&key) {
            self.recent_groups[slot] = key;
            return true;
        }
        false
    }

    pub(crate) fn remember_group(&mut self, group: &Arc<InputGroup>) -> usize {
        let key = Arc::as_ptr(group) as usize;
        if self.groups.capacity() == 0 {
            self.groups.reserve(128);
        }
        self.groups.insert(key, Arc::downgrade(group));
        self.recent_groups[group_cache_slot(key)] = key;
        key
    }

    pub(crate) fn forget_group(&mut self, key: usize) {
        self.groups.remove(&key);
        let slot = group_cache_slot(key);
        if self.recent_groups[slot] == key {
            self.recent_groups[slot] = 0;
        }
    }

    pub(crate) fn use_group(&mut self, accesses: &[BufferAccess]) {
        self.input.reserve(accesses.len());
        if self.overwritten.is_empty() {
            for access in accesses {
                let start = access.address;
                let end = start + access.size;
                if start >= end {
                    continue;
                }
                if access.read {
                    push_range(&mut self.input, &mut self.input_compact, start, end);
                }
                if access.write {
                    push_range(&mut self.writes, &mut self.writes_compact, start, end);
                }
            }
            return;
        }
        for access in accesses {
            self.use_operand(
                access.address,
                access.address + access.size,
                access.read,
                access.write,
                false,
            );
        }
    }

    pub(crate) fn use_operand(
        &mut self,
        start: u64,
        end: u64,
        read: bool,
        write: bool,
        full_overwrite: bool,
    ) {
        if start >= end {
            return;
        }
        if read {
            self.overwritten.gaps(start, end, |l, r| {
                push_range(&mut self.input, &mut self.input_compact, l, r);
            });
        }
        if write {
            push_range(&mut self.writes, &mut self.writes_compact, start, end);
        }
        if full_overwrite {
            self.overwritten.insert(start, end)
        }
    }
    pub(crate) fn seal(
        mut self,
        mappings: &[Arc<crate::map::Mapping>],
    ) -> (crate::CpuInputs, usize) {
        let groups = std::mem::take(&mut self.groups);
        recycle_groups_map(groups);
        coalesce(&mut self.input);
        if self.writes.is_empty() {
            let cpu = crate::CpuInputs::project(
                self.input.into_iter().map(|(start, end)| BufferAccess {
                    address: start,
                    size: end - start,
                    read: true,
                    write: false,
                }),
                mappings,
            );
            return (cpu, 0);
        }
        coalesce(&mut self.writes);
        let mut writers = 0;
        let cpu = crate::CpuInputs::project(
            Self::accesses(self.input, self.writes).inspect(|range| {
                writers += usize::from(range.write);
            }),
            mappings,
        );
        (cpu, writers)
    }

    fn accesses(
        input: Vec<(u64, u64)>,
        writes: Vec<(u64, u64)>,
    ) -> impl Iterator<Item = BufferAccess> {
        let mut reads = input.into_iter().flat_map(|(a, b)| [a, b]).peekable();
        let mut writes = writes.into_iter().flat_map(|(a, b)| [a, b]).peekable();
        let mut last = 0u64;
        let mut mask = 0u8;
        std::iter::from_fn(move || {
            loop {
                let read = reads.peek().copied();
                let write = writes.peek().copied();
                let pos = match (read, write) {
                    (Some(a), Some(b)) => a.min(b),
                    (Some(a), None) | (None, Some(a)) => a,
                    (None, None) => return None,
                };
                let access = (mask != 0).then_some(BufferAccess {
                    address: last,
                    size: pos - last,
                    read: mask & 1 != 0,
                    write: mask & 2 != 0,
                });
                if read == Some(pos) {
                    reads.next();
                    mask ^= 1;
                }
                if write == Some(pos) {
                    writes.next();
                    mask ^= 2;
                }
                last = pos;
                if access.is_some() {
                    return access;
                }
            }
        })
    }
}

pub(crate) fn freeze_ranges(
    mut input: Vec<(u64, u64)>,
    mut writes: Vec<(u64, u64)>,
) -> smallvec::SmallVec<[BufferAccess; 4]> {
    coalesce(&mut input);
    if writes.is_empty() {
        return input
            .into_iter()
            .map(|(start, end)| BufferAccess {
                address: start,
                size: end - start,
                read: true,
                write: false,
            })
            .collect();
    }
    coalesce(&mut writes);
    Footprint::accesses(input, writes).collect()
}

#[inline]
pub(crate) fn push_range(ranges: &mut Vec<(u64, u64)>, compact: &mut usize, start: u64, end: u64) {
    if start < end {
        if let Some(last) = ranges.last_mut()
            && start <= last.1
            && end >= last.0
        {
            if start < last.0 {
                last.0 = start;
            }
            if end > last.1 {
                last.1 = end;
            }
            return;
        }
        ranges.push((start, end));
        if ranges.len() >= (*compact).max(4096) {
            coalesce(ranges);
            *compact = ranges.len().saturating_mul(2).max(4096);
        }
    }
}

fn coalesce(ranges: &mut Vec<(u64, u64)>) {
    if ranges.len() <= 1 {
        return;
    }
    if ranges.windows(2).any(|w| w[0].0 > w[1].0) {
        ranges.sort_unstable_by_key(|&(start, _)| start);
    }
    let mut write = 0;
    for read in 1..ranges.len() {
        let (start, end) = ranges[read];
        if start <= ranges[write].1 {
            if end > ranges[write].1 {
                ranges[write].1 = end;
            }
        } else {
            write += 1;
            ranges[write] = (start, end);
        }
    }
    ranges.truncate(write + 1);
}
