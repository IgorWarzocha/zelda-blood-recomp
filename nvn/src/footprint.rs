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

/// Origin of a read, before the canonical byte union erases operand roles.
#[derive(Clone, Copy, Debug, Ord, PartialOrd, PartialEq, Eq)]
pub enum InputRole {
    Other,
    Vertex,
    Index,
    Indirect,
    Uniform,
    GraphicsStorage,
    GraphicsStorageWrite,
    ComputeStorage,
    ComputeStorageWrite,
    DescriptorBuffer,
}

pub fn input_authority_diagnostics() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("ZELDA_NVN_INPUT_AUTHORITY").as_deref() == Ok("1"))
}

#[derive(Clone, Copy)]
pub struct InputRead {
    pub start: u64,
    pub end: u64,
    pub operation: usize,
    pub role: InputRole,
}

#[derive(Default)]
pub(crate) struct InputReads {
    pub(crate) rows: Vec<InputRead>,
    pub(crate) truncated: bool,
}

#[derive(Default)]
pub(crate) struct Footprint {
    input: Ranges,
    writes: Ranges,
    overwritten: Ranges,
    trace: InputReads,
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
    pub(crate) fn append_piece(&mut self, piece: &Self, removed: usize) {
        for range in piece.input.ranges() {
            self.overwritten.gaps(range.start, range.end, |a, b| {
                self.input.insert(a, b);
            });
        }
        for row in &piece.trace.rows {
            self.overwritten.gaps(row.start, row.end, |start, end| {
                if self.trace.rows.len() == 4096 {
                    self.trace.truncated = true;
                } else {
                    self.trace.rows.push(InputRead {
                        start,
                        end,
                        operation: row.operation - removed,
                        role: row.role,
                    });
                }
            });
        }
        self.trace.truncated |= piece.trace.truncated;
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
                None,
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
        operand: Option<(usize, InputRole)>,
    ) {
        if start == end {
            return;
        }
        if read {
            self.overwritten.gaps(start, end, |l, r| {
                self.input.insert(l, r);
                if let Some((operation, role)) = operand {
                    if self.trace.rows.len() < 4096 {
                        self.trace.rows.push(InputRead {
                            start: l,
                            end: r,
                            operation,
                            role,
                        });
                    } else {
                        self.trace.truncated = true;
                    }
                }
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

    pub(crate) fn seal(
        self,
        mappings: &[Arc<crate::map::Mapping>],
    ) -> (crate::CpuInputs, InputReads, usize) {
        let mut writers = 0;
        let cpu = crate::CpuInputs::project(
            Self::accesses(self.input, self.writes).inspect(|range| {
                writers += usize::from(range.write);
            }),
            mappings,
        );
        (cpu, self.trace, writers)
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
