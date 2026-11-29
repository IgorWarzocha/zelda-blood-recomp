//! Exact last-write clocks indexed by mapping-relative page number.
use std::ops::Range;

const BLOCK_PAGES: usize = 256;
const GROUP_BLOCKS: usize = 32;
const GROUP_PAGES: usize = GROUP_BLOCKS * BLOCK_PAGES;

struct Block {
    newest: u64,
    pages: [u64; BLOCK_PAGES],
}

#[derive(Default)]
struct Group {
    newest: u64,
    blocks: [Option<Box<Block>>; GROUP_BLOCKS],
}

#[derive(Default)]
pub(in crate::host) struct PageEpochs {
    groups: Vec<Option<Box<Group>>>,
    clock: u64,
}

impl PageEpochs {
    pub(super) fn set_clock(&mut self, clock: u64) {
        debug_assert!(clock >= self.clock);
        self.clock = clock;
    }

    pub(super) fn mark_range_at(&mut self, first: usize, count: usize, clock: u64) {
        if count == 0 {
            return;
        }
        let end = first + count;
        let mut page = first;
        while page < end {
            let index = page / GROUP_PAGES;
            if index >= self.groups.len() {
                self.groups.resize_with(index + 1, || None);
            }
            let group = self.groups[index].get_or_insert_with(Box::default);
            group.newest = clock;
            let limit = end.min((index + 1) * GROUP_PAGES);
            while page < limit {
                let block =
                    group.blocks[page / BLOCK_PAGES % GROUP_BLOCKS].get_or_insert_with(|| {
                        Box::new(Block {
                            newest: 0,
                            pages: [0; BLOCK_PAGES],
                        })
                    });
                let offset = page % BLOCK_PAGES;
                let len = (limit - page).min(BLOCK_PAGES - offset);
                block.pages[offset..offset + len].fill(clock);
                block.newest = clock;
                page += len;
            }
        }
    }

    pub(super) fn written_range(&mut self, first: usize, count: usize) {
        if count == 0 {
            return;
        }
        self.clock = self
            .clock
            .checked_add(1)
            .expect("CPU write clock exhausted");
        let clock = self.clock;
        self.mark_range_at(first, count, clock);
    }

    pub(super) fn checkpoint(&self) -> u64 {
        self.clock
    }

    /// With a checked, monotonic clock a page can only differ from its
    /// captured epoch if its last write is newer than the capture. This
    /// remains true for clipped queries, even after writes outside the clip.
    /// The caller owns mapping identity, permissions and native-write harvest.
    pub(super) fn unchanged_since(&self, first: usize, count: usize, clock: u64) -> bool {
        if clock >= self.clock {
            return clock == self.clock;
        }
        if count == 0 {
            return true;
        }
        if count == 1 {
            let Some(group) = self
                .groups
                .get(first / GROUP_PAGES)
                .and_then(Option::as_deref)
            else {
                return true;
            };
            if group.newest <= clock {
                return true;
            }
            let Some(block) = group.blocks[first / BLOCK_PAGES % GROUP_BLOCKS].as_deref() else {
                return true;
            };
            if block.newest <= clock {
                return true;
            }
            return block.pages[first % BLOCK_PAGES] <= clock;
        }
        !self
            .newer_groups(first..first + count, clock)
            .any(|(base, group, range)| {
                range.len() == GROUP_PAGES
                    || newer_blocks(base, group, range, clock).any(|(_, epochs)| {
                        epochs.len() == BLOCK_PAGES || epochs.iter().any(|&last| last > clock)
                    })
            })
    }

    /// Visit only possible changed leaves, once and in page order.
    pub(super) fn for_each_newer_page(
        &self,
        pages: Range<usize>,
        clock: u64,
        mut visit: impl FnMut(usize),
    ) {
        if clock >= self.clock || pages.is_empty() {
            return;
        }
        let first = pages.start;
        if first + 1 == pages.end {
            if let Some(group) = self
                .groups
                .get(first / GROUP_PAGES)
                .and_then(Option::as_deref)
                && group.newest > clock
                && let Some(block) = group.blocks[first / BLOCK_PAGES % GROUP_BLOCKS].as_deref()
                && block.newest > clock
                && block.pages[first % BLOCK_PAGES] > clock
            {
                visit(first);
            }
            return;
        }
        let first_g = (pages.start / GROUP_PAGES).min(self.groups.len());
        let limit_g = pages.end.div_ceil(GROUP_PAGES).min(self.groups.len());
        for (gi, group) in self.groups[first_g..limit_g].iter().enumerate() {
            let Some(group) = group.as_deref().filter(|g| g.newest > clock) else {
                continue;
            };
            let g_base = (first_g + gi) * GROUP_PAGES;
            let g_start = g_base.max(pages.start);
            let g_end = (g_base + GROUP_PAGES).min(pages.end);
            let first_b = (g_start - g_base) / BLOCK_PAGES;
            let limit_b = (g_end - g_base).div_ceil(BLOCK_PAGES);
            for (bi, block) in group.blocks[first_b..limit_b].iter().enumerate() {
                let Some(block) = block.as_deref().filter(|b| b.newest > clock) else {
                    continue;
                };
                let lo = g_base + (first_b + bi) * BLOCK_PAGES;
                let start = g_start.max(lo);
                let end = g_end.min(lo + BLOCK_PAGES);
                for (offset, &last) in block.pages[start - lo..end - lo].iter().enumerate() {
                    if last > clock {
                        visit(start + offset);
                    }
                }
            }
        }
    }

    fn newer_groups(
        &self,
        pages: Range<usize>,
        clock: u64,
    ) -> impl Iterator<Item = (usize, &Group, Range<usize>)> + '_ {
        let first = (pages.start / GROUP_PAGES).min(self.groups.len());
        let limit = if clock >= self.clock || pages.is_empty() {
            first
        } else {
            pages.end.div_ceil(GROUP_PAGES).min(self.groups.len())
        };
        self.groups[first..limit]
            .iter()
            .enumerate()
            .filter_map(move |(index, group)| {
                let group = group.as_deref().filter(|group| group.newest > clock)?;
                let base = (first + index) * GROUP_PAGES;
                Some((
                    base,
                    group,
                    base.max(pages.start)..(base + GROUP_PAGES).min(pages.end),
                ))
            })
    }
}

fn newer_blocks(
    base: usize,
    group: &Group,
    pages: Range<usize>,
    clock: u64,
) -> impl Iterator<Item = (usize, &[u64])> {
    let first = (pages.start - base) / BLOCK_PAGES;
    let limit = (pages.end - base).div_ceil(BLOCK_PAGES);
    group.blocks[first..limit]
        .iter()
        .enumerate()
        .filter_map(move |(index, block)| {
            let block = block.as_deref().filter(|block| block.newest > clock)?;
            let lo = base + (first + index) * BLOCK_PAGES;
            let start = pages.start.max(lo);
            let end = pages.end.min(lo + BLOCK_PAGES);
            Some((start, &block.pages[start - lo..end - lo]))
        })
}
