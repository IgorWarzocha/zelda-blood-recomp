//! Exact GPU-visible ownership runs. Physical extents remain in the catalogue.
use super::*;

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
pub(super) struct Runs(Vec<Run>);

impl Runs {
    pub(super) fn owner(&self, address: u64) -> Result<Option<(u64, u64)>, Error> {
        let after = self.0.partition_point(|run| run.start <= address);
        match after.checked_sub(1).map(|index| self.0[index]) {
            Some(run) if address < run.end && run.cover.count == 1 => {
                Ok(Some((run.cover.objects_xor, run.end)))
            }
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
        let first = self.0.partition_point(|run| run.end <= start);
        let last = first + self.0[first..].partition_point(|run| run.start < end);
        let changed = &self.0[first..last];
        let single = Cover::default().add(object);
        if changed.is_empty() {
            assert!(insert, "GPU pool missing from its own address index");
            self.0.insert(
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
            self.0.remove(first);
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
            && let Some(prev) = first.checked_sub(1).map(|i| self.0[i])
            && prev.end == head.start
            && prev.cover == head.cover
        {
            head.start = prev.start;
            first -= 1;
        }
        if let Some(tail) = edited.last_mut()
            && let Some(next) = self.0.get(last)
            && tail.end == next.start
            && tail.cover == next.cover
        {
            tail.end = next.end;
            last += 1;
        }
        self.0.splice(first..last, edited);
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
