//! Authoritative permission runs within one owned reservation.
use super::{ST_READ, ST_RW};

const CHUNK_SHIFT: usize = 12;
const CHUNK_PAGES: usize = 1 << CHUNK_SHIFT;

pub(super) struct PageStates {
    pages: usize,
    runs: Runs,
}

#[derive(Clone)]
enum Chunk {
    Uniform(u8),
    Pages(Box<[u8; CHUNK_PAGES]>),
}

enum Runs {
    Uniform(u8),
    Chunks(Vec<Chunk>),
}

impl PageStates {
    pub(super) fn new(pages: usize, state: u8) -> Self {
        assert!(pages != 0);
        Self {
            pages,
            runs: Runs::Uniform(state),
        }
    }

    /// Change exactly these pages after the corresponding host operation has
    /// succeeded. Adjacent equal runs stay coalesced per chunk.
    pub(super) fn set(&mut self, first: usize, count: usize, state: u8) {
        let end = first.checked_add(count).expect("permission span overflow");
        assert!(count != 0 && end <= self.pages);
        if first == 0 && end == self.pages {
            self.runs = Runs::Uniform(state);
            return;
        }
        if let Runs::Uniform(previous) = self.runs {
            if previous == state {
                return;
            }
            self.runs = Runs::Chunks(vec![
                Chunk::Uniform(previous);
                self.pages.div_ceil(CHUNK_PAGES)
            ]);
        }
        let Runs::Chunks(chunks) = &mut self.runs else {
            unreachable!();
        };
        let first_chunk = first >> CHUNK_SHIFT;
        let last_chunk = (end - 1) >> CHUNK_SHIFT;
        for c in first_chunk..=last_chunk {
            let base = c << CHUNK_SHIFT;
            let len = (self.pages - base).min(CHUNK_PAGES);
            let lo = first.saturating_sub(base);
            let hi = (end - base).min(len);
            if lo == 0 && hi == len {
                chunks[c] = Chunk::Uniform(state);
                continue;
            }
            match &mut chunks[c] {
                Chunk::Uniform(previous) if *previous == state => {}
                chunk @ Chunk::Uniform(_) => {
                    let Chunk::Uniform(previous) = *chunk else {
                        unreachable!()
                    };
                    let mut pages = Box::new([previous; CHUNK_PAGES]);
                    pages[lo..hi].fill(state);
                    *chunk = Chunk::Pages(pages);
                }
                Chunk::Pages(pages) => {
                    pages[lo..hi].fill(state);
                    if pages[..len].iter().all(|&s| s == state) {
                        chunks[c] = Chunk::Uniform(state);
                    }
                }
            }
        }
    }

    #[inline]
    pub(super) fn allow(&self, first: usize, count: usize, write: bool) -> bool {
        let Some(end) = first.checked_add(count).filter(|&end| end <= self.pages) else {
            return false;
        };
        if count == 0 {
            return true;
        }
        let allowed = |state| state == ST_RW || (!write && state == ST_READ);
        match &self.runs {
            Runs::Uniform(state) => allowed(*state),
            Runs::Chunks(chunks) => {
                let first_chunk = first >> CHUNK_SHIFT;
                let last_chunk = (end - 1) >> CHUNK_SHIFT;
                for c in first_chunk..=last_chunk {
                    let base = c << CHUNK_SHIFT;
                    let len = (self.pages - base).min(CHUNK_PAGES);
                    let lo = first.saturating_sub(base);
                    let hi = (end - base).min(len);
                    match &chunks[c] {
                        Chunk::Uniform(state) => {
                            if !allowed(*state) {
                                return false;
                            }
                        }
                        Chunk::Pages(pages) => {
                            if !pages[lo..hi].iter().all(|&s| allowed(s)) {
                                return false;
                            }
                        }
                    }
                }
                true
            }
        }
    }

    pub(super) fn visit_runs(&self, mut visit: impl FnMut(usize, usize, u8)) {
        match &self.runs {
            Runs::Uniform(state) => visit(0, self.pages, *state),
            Runs::Chunks(chunks) => {
                let mut cur_start = 0usize;
                let mut cur_end = 0usize;
                let mut cur_state = 0u8;
                let mut emit = |s: usize, e: usize, st: u8| {
                    if cur_end == s && cur_state == st {
                        cur_end = e;
                    } else {
                        if cur_start < cur_end {
                            visit(cur_start, cur_end, cur_state);
                        }
                        cur_start = s;
                        cur_end = e;
                        cur_state = st;
                    }
                };
                for (c, chunk) in chunks.iter().enumerate() {
                    let base = c << CHUNK_SHIFT;
                    let len = (self.pages - base).min(CHUNK_PAGES);
                    match chunk {
                        Chunk::Uniform(st) => emit(base, base + len, *st),
                        Chunk::Pages(pages) => {
                            let mut i = 0;
                            while i < len {
                                let st = pages[i];
                                let mut j = i + 1;
                                while j < len && pages[j] == st {
                                    j += 1;
                                }
                                emit(base + i, base + j, st);
                                i = j;
                            }
                        }
                    }
                }
                if cur_start < cur_end {
                    visit(cur_start, cur_end, cur_state);
                }
            }
        }
    }
}
