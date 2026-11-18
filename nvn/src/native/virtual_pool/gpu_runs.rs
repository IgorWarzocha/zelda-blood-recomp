//! Exact GPU-visible ownership runs. Physical extents remain in the catalogue.
use super::*;
use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};

const RECENT_RUNS: usize = 64;
static NEXT_REVISION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy)]
struct Recent {
    revision: u64,
    start: u64,
    end: u64,
    object: u64,
}

thread_local! {
    static RECENT: RefCell<[Recent; RECENT_RUNS]> =
        const { RefCell::new([Recent { revision: 0, start: 0, end: 0, object: 0 }; RECENT_RUNS]) };
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
struct Cover {
    count: usize,
    objects_xor: u64,
}

impl Cover {
    fn add(self, object: u64) -> Self {
        Self {
            count: self.count + 1,
            objects_xor: self.objects_xor ^ object,
        }
    }

    fn remove(self, object: u64) -> Self {
        assert_ne!(
            self.count, 0,
            "retired GPU pool must cover its entire extent"
        );
        let reduced = Self {
            count: self.count - 1,
            objects_xor: self.objects_xor ^ object,
        };
        assert!(reduced.count != 0 || reduced.objects_xor == 0);
        reduced
    }
}

#[derive(Clone, Copy)]
struct Run {
    start: u64,
    end: u64,
    cover: Cover,
}

#[derive(Default)]
pub(super) struct Runs {
    runs: Vec<Run>,
    revision: u64,
}

impl Runs {
    pub(super) fn owner(&self, address: u64) -> Result<Option<(u64, u64)>, Error> {
        let slot = (((address >> 16) ^ (address >> 28)) as usize) & (RECENT_RUNS - 1);
        RECENT.with(|recent| {
            let mut entries = recent.borrow_mut();
            let entry = &mut entries[slot];
            if entry.revision == self.revision && entry.start <= address && address < entry.end {
                return Ok(Some((entry.object, entry.end)));
            }
            self.find(address).map(|run| {
                run.map(|run| {
                    let object = run.cover.objects_xor;
                    // Cache no pointers or mappings. An edit revokes the
                    // witness, and physical extent resolution still uses the
                    // live catalogue plus the original backing identity.
                    *entry = Recent {
                        revision: self.revision,
                        start: run.start,
                        end: run.end,
                        object,
                    };
                    (object, run.end)
                })
            })
        })
    }

    fn find(&self, address: u64) -> Result<Option<Run>, Error> {
        let after = self.runs.partition_point(|run| run.start <= address);
        match after.checked_sub(1).map(|index| self.runs[index]) {
            Some(run) if address < run.end && run.cover.count == 1 => Ok(Some(run)),
            Some(run) if address < run.end => {
                Err(Error::Unsupported("overlapping GPU pool ranges".into()))
            }
            _ => Ok(None),
        }
    }

    pub(super) fn insert(&mut self, info: PoolInfo, object: u64) {
        if info.flags & GPU_NO_ACCESS != 0 {
            return;
        }
        self.update(info.base, info.base + info.size, object, true);
    }

    pub(super) fn remove(&mut self, info: PoolInfo, object: u64) {
        if info.flags & GPU_NO_ACCESS != 0 {
            return;
        }
        self.update(info.base, info.base + info.size, object, false);
    }

    fn update(&mut self, start: u64, end: u64, object: u64, insert: bool) {
        self.revision = NEXT_REVISION
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("GPU ownership revision exhausted");
        let first = self.runs.partition_point(|run| run.end <= start);
        let last = first + self.runs[first..].partition_point(|run| run.start < end);
        let changed = &self.runs[first..last];
        let single = Cover::default().add(object);
        if changed.is_empty() {
            assert!(insert, "GPU pool missing from its own address index");
            self.runs.insert(
                first,
                Run {
                    start,
                    end,
                    cover: single,
                },
            );
            return;
        }
        if !insert
            && let [run] = changed
            && run.start == start
            && run.end == end
            && run.cover == single
        {
            self.runs.remove(first);
            return;
        }

        // The exact lifecycle owner contributes once throughout this original
        // allocation. XOR is reversible, so overlaps need no per-run owner
        // list or retirement rescan. Read the encoded owner only at count=1;
        // equal ambiguous aggregates are interchangeable under clipped edits.
        let mut edited = Vec::new();
        let mut cursor = start;
        for &run in changed {
            let lo = run.start.max(start);
            let hi = run.end.min(end);
            if run.start < lo {
                append(&mut edited, run.start, lo, run.cover);
            }
            if cursor < lo {
                assert!(insert, "retired GPU pool cannot contain a catalogue gap");
                append(&mut edited, cursor, lo, single);
            }
            let cover = if insert {
                run.cover.add(object)
            } else {
                run.cover.remove(object)
            };
            append(&mut edited, lo, hi, cover);
            if hi < run.end {
                append(&mut edited, hi, run.end, run.cover);
            }
            cursor = hi;
        }
        if cursor < end {
            assert!(insert, "retired GPU pool cannot have an uncovered tail");
            append(&mut edited, cursor, end, single);
        }

        // Restore maximal adjacent runs only at the edges of this edit.
        let mut first = first;
        let mut last = last;
        if let Some(head) = edited.first_mut()
            && let Some(prev) = first.checked_sub(1).map(|i| self.runs[i])
            && prev.end == head.start
            && prev.cover == head.cover
        {
            head.start = prev.start;
            first -= 1;
        }
        if let Some(tail) = edited.last_mut()
            && let Some(next) = self.runs.get(last)
            && tail.end == next.start
            && tail.cover == next.cover
        {
            tail.end = next.end;
            last += 1;
        }
        self.runs.splice(first..last, edited);
    }
}

fn append(runs: &mut Vec<Run>, start: u64, end: u64, cover: Cover) {
    if cover.count == 0 {
        return;
    }
    if let Some(last) = runs.last_mut()
        && last.end == start
        && last.cover == cover
    {
        last.end = end;
    } else {
        runs.push(Run { start, end, cover });
    }
}
