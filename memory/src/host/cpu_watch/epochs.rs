//! Exact last-write clocks indexed by mapping-relative page number.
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
    pub(super) fn written_range(&mut self, first: usize, count: usize) {
        if count == 0 {
            return;
        }
        self.clock = self
            .clock
            .checked_add(1)
            .expect("CPU write clock exhausted");
        let end = first + count;
        let mut page = first;
        while page < end {
            let index = page / GROUP_PAGES;
            if index >= self.groups.len() {
                self.groups.resize_with(index + 1, || None);
            }
            let group = self.groups[index].get_or_insert_with(Box::default);
            group.newest = self.clock;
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
                block.pages[offset..offset + len].fill(self.clock);
                block.newest = self.clock;
                page += len;
            }
        }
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
        let end = first + count;
        let mut page = first;
        while page < end {
            let index = page / GROUP_PAGES;
            let limit = end.min((index + 1) * GROUP_PAGES);
            if let Some(Some(group)) = self.groups.get(index)
                && group.newest > clock
            {
                if limit - page == GROUP_PAGES {
                    return false;
                }
                while page < limit {
                    let offset = page % BLOCK_PAGES;
                    let len = (limit - page).min(BLOCK_PAGES - offset);
                    if let Some(block) = &group.blocks[page / BLOCK_PAGES % GROUP_BLOCKS]
                        && block.newest > clock
                        && (len == BLOCK_PAGES
                            || block.pages[offset..offset + len]
                                .iter()
                                .any(|&last| last > clock))
                    {
                        return false;
                    }
                    page += len;
                }
            } else {
                page = limit;
            }
        }
        true
    }
}
