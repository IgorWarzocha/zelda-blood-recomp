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
    input: Ranges,
    writes: Ranges,
    overwritten: Ranges,
    groups: FastHashMap<usize, Weak<InputGroup>>,
}
impl Footprint {
    pub(crate) fn into_piece(mut self) -> Self {
        // This receipt will not admit another invocation.
        self.groups = FastHashMap::default();
        self
    }

    /// A piece describes reads before its own complete overwrites. Apply the
    /// surviving predecessor's overwrites before adding its exact inputs.
    pub(crate) fn append_piece(&mut self, piece: &Self) {
        for range in piece.input.ranges() {
            self.overwritten.gaps(range.start, range.end, |a, b| {
                self.input.insert(a, b);
            });
        }
        for range in piece.writes.ranges() {
            self.writes.insert(range.start, range.end);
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
        self.groups.insert(key, Arc::downgrade(group));
        key
    }

    pub(crate) fn forget_group(&mut self, key: usize) {
        self.groups.remove(&key);
    }

    pub(crate) fn use_group(&mut self, accesses: &[BufferAccess]) {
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
        if start == end {
            return;
        }
        if read {
            self.overwritten.gaps(start, end, |l, r| {
                self.input.insert(l, r);
            });
        }
        if write {
            self.writes.insert(start, end)
        }
        if full_overwrite {
            self.overwritten.insert(start, end)
        }
    }
    pub(crate) fn freeze_group(self) -> Box<[BufferAccess]> {
        Self::accesses(self.input, self.writes).collect()
    }

    pub(crate) fn seal(self, mappings: &[Arc<crate::map::Mapping>]) -> (crate::CpuInputs, usize) {
        let mut writers = 0;
        let cpu = crate::CpuInputs::project(
            Self::accesses(self.input, self.writes).inspect(|range| {
                writers += usize::from(range.write);
            }),
            mappings,
        );
        (cpu, writers)
    }

    fn accesses(input: Ranges, writes: Ranges) -> impl Iterator<Item = BufferAccess> {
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
