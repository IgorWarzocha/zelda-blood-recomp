//! Logical bytes requiring prior contents, and bytes possibly written, at list sealing.
use crate::hazards::Ranges;
use crate::physical::InputGroup;
use platform::fast_hash::FastHashMap;
use std::sync::{Arc, Weak};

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
}
impl Footprint {
    pub(crate) fn into_piece(mut self) -> Self {
        // This receipt will not admit another invocation.
        coalesce(&mut self.input);
        coalesce(&mut self.writes);
        self.groups = FastHashMap::default();
        self
    }

    /// A piece describes reads before its own complete overwrites. Apply the
    /// surviving predecessor's overwrites before adding its exact inputs.
    pub(crate) fn append_piece(&mut self, piece: &Self) {
        self.input.reserve(piece.input.len());
        self.writes.reserve(piece.writes.len());
        for &(start, end) in &piece.input {
            self.overwritten.gaps(start, end, |a, b| {
                push_range(&mut self.input, &mut self.input_compact, a, b);
            });
        }
        for &(start, end) in &piece.writes {
            push_range(&mut self.writes, &mut self.writes_compact, start, end);
        }
        for range in piece.overwritten.ranges() {
            self.overwritten.insert(range.start, range.end);
        }
    }

    pub(crate) fn has_group(&self, group: &Arc<InputGroup>) -> bool {
        self.groups.contains_key(&(Arc::as_ptr(group) as usize))
    }

    pub(crate) fn remember_group(&mut self, group: &Arc<InputGroup>) -> usize {
        let key = Arc::as_ptr(group) as usize;
        if self.groups.is_empty() {
            self.groups.reserve(64);
        }
        self.groups.insert(key, Arc::downgrade(group));
        key
    }

    pub(crate) fn forget_group(&mut self, key: usize) {
        self.groups.remove(&key);
    }

    pub(crate) fn use_group(&mut self, accesses: &[BufferAccess]) {
        self.input.reserve(accesses.len());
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
    pub(crate) fn freeze_group(self) -> Box<[BufferAccess]> {
        freeze_ranges(self.input, self.writes)
    }

    pub(crate) fn seal(
        mut self,
        mappings: &[Arc<crate::map::Mapping>],
    ) -> (crate::CpuInputs, usize) {
        coalesce(&mut self.input);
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
) -> Box<[BufferAccess]> {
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
