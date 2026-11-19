use super::{Range, WriteSuffix};

#[derive(Default)]
pub(super) struct Epoch {
    // Live inserts can re-add bytes removed from the immutable suffix.
    added: Vec<Range>,
    base: Option<MaskedSuffix>,
}

struct MaskedSuffix {
    suffix: WriteSuffix,
    cuts: Vec<Range>,
}

pub(super) struct Query {
    pub(super) matched: bool,
    pub(super) indexed: bool,
    pub(super) masked: bool,
}

impl MaskedSuffix {
    fn query(&self, (lo, hi): Range, known_overlap: bool) -> (bool, bool) {
        if known_overlap && self.cuts.is_empty() {
            return (true, false);
        }
        let (start, end) = self.suffix.extent();
        let mut at = lo.max(start);
        let hi = hi.min(end);
        if at >= hi {
            return (false, false);
        }
        let first = self.cuts.partition_point(|&(_, end)| end <= at);
        let mut masked = false;
        for &(start, end) in &self.cuts[first..] {
            if start >= hi {
                break;
            }
            masked = true;
            if self.suffix.overlaps((at, start)) {
                return (true, masked);
            }
            at = end;
            if at >= hi {
                return (false, masked);
            }
        }
        (
            (known_overlap && !masked) || self.suffix.overlaps((at, hi)),
            masked,
        )
    }
}

impl Epoch {
    pub(super) fn adopt(&mut self, suffix: WriteSuffix) {
        debug_assert!(self.base.is_none() && self.added.is_empty());
        self.base = Some(MaskedSuffix {
            suffix,
            cuts: Vec::new(),
        });
    }

    pub(super) fn insert(&mut self, start: u64, end: u64) -> bool {
        insert_union(&mut self.added, start, end)
    }

    pub(super) fn has_added(&self) -> bool {
        !self.added.is_empty()
    }

    pub(super) fn has_base(&self) -> bool {
        self.base.is_some()
    }

    pub(super) fn query(&self, range @ (lo, hi): Range, added: bool, base_hit: bool) -> Query {
        if added {
            let at = self.added.partition_point(|&(_, end)| end <= lo);
            if self.added.get(at).is_some_and(|&(start, _)| start < hi) {
                return Query {
                    matched: true,
                    indexed: false,
                    masked: false,
                };
            }
        }
        let (matched, masked) = if base_hit {
            self.base.as_ref().unwrap().query(range, true)
        } else {
            (false, false)
        };
        Query {
            matched,
            indexed: base_hit,
            masked,
        }
    }

    /// Cut only this ledger's epoch. Shared destination geometry never
    /// changes, and a later live insert does not inherit an earlier cut.
    pub(super) fn cut(&mut self, range @ (lo, hi): Range, added: bool, base_hit: bool) {
        if added {
            let first = self.added.partition_point(|&(_, end)| end <= lo);
            let last = self.added.partition_point(|&(start, _)| start < hi);
            if first < last {
                let fragments = [(self.added[first].0, lo), (hi, self.added[last - 1].1)];
                self.added
                    .splice(first..last, fragments.into_iter().filter(|&(a, b)| a < b));
            }
        }
        if base_hit {
            let base = self.base.as_mut().unwrap();
            if base.query(range, true).0 {
                let extent = base.suffix.extent();
                insert_union(&mut base.cuts, lo.max(extent.0), hi.min(extent.1));
                if !base.query(extent, false).0 {
                    self.base = None;
                }
            }
        }
    }
}

fn insert_union(ranges: &mut Vec<Range>, start: u64, end: u64) -> bool {
    let first = ranges.partition_point(|&(_, hi)| hi < start);
    if ranges
        .get(first)
        .is_some_and(|&(lo, hi)| lo <= start && end <= hi)
    {
        return true;
    }
    let mut union = (start, end);
    let mut last = first;
    while let Some(&(lo, hi)) = ranges.get(last).filter(|&&(lo, _)| lo <= union.1) {
        union = (union.0.min(lo), union.1.max(hi));
        last += 1;
    }
    if first == last && first == ranges.len() {
        ranges.push(union);
    } else if last == first + 1 {
        ranges[first] = union;
    } else {
        ranges.splice(first..last, [union]);
    }
    false
}
