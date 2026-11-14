//! Permanent scoped synchronous-WP promotion and sparse pre-write retention.
use super::{
    CpuGuard, HostMap, PAGE_SIZE,
    cpu_io::READ_BATCH_LIMIT,
    cpu_watch::{GenerationMapping, ReadGeneration},
    native_watch,
};
use std::{
    collections::BTreeSet,
    io,
    sync::{Arc, Weak},
};

#[derive(Default)]
pub(super) struct Synchronous {
    ranges: Vec<(u64, u64)>,
    dirty: BTreeSet<u64>,
    generations: Vec<Weak<ReadGeneration>>,
}

struct PreservedPage<'a> {
    page: u64,
    source: u64,
    bytes: Vec<u8>,
    owners: Vec<&'a Arc<ReadGeneration>>,
}

fn preserve_batch(pages: &mut Vec<PreservedPage<'_>>) -> io::Result<()> {
    {
        let mut copies: Vec<_> = pages
            .iter_mut()
            .map(|page| (page.source, page.bytes.as_mut_slice()))
            .collect();
        HostMap::read_many(&mut copies)?;
    }
    // No partial read becomes retained history. Preserve original ownership
    // and publish every saved page only after the complete copy succeeded.
    for page in pages.drain(..) {
        let bytes = Arc::new(page.bytes);
        for owner in page.owners {
            owner.save(page.page, bytes.clone())?;
        }
    }
    Ok(())
}

impl Synchronous {
    pub(super) fn contains(&self, page: u64) -> bool {
        let next = self.ranges.partition_point(|&(lo, _)| lo <= page);
        next != 0 && page < self.ranges[next - 1].1
    }

    pub(super) fn spans(&self, lo: u64, hi: u64) -> Vec<(u64, u64, bool)> {
        let mut at = lo;
        let mut spans = Vec::new();
        if lo >= hi {
            return spans;
        }
        let first = self.ranges.partition_point(|&(_, end)| end <= lo);
        for &(start, end) in &self.ranges[first..] {
            if start >= hi {
                break;
            }
            if at < start {
                spans.push((at, start.min(hi), false));
            }
            let end = end.min(hi);
            spans.push((at.max(start), end, true));
            at = end;
        }
        if at < hi {
            spans.push((at, hi, false));
        }
        spans
    }

    fn promote(
        &mut self,
        async_fd: i32,
        sync_fd: i32,
        ranges: &[(u64, u64)],
    ) -> io::Result<Vec<(u64, u64)>> {
        let mut requested = ranges.to_vec();
        merge(&mut requested);
        let mut promoted = Vec::new();
        for (lo, hi) in requested {
            for (start, end, sync) in self.spans(lo, hi) {
                if !sync {
                    if let Err(error) = native_watch::promote(async_fd, sync_fd, start, end - start)
                    {
                        if !promoted.is_empty() {
                            eprintln!(
                                "memory: partial native COW promotion cannot retain old CPU proofs: {error}"
                            );
                            std::process::abort();
                        }
                        return Err(error);
                    }
                    promoted.push((start, end));
                    self.ranges.push((start, end));
                    merge(&mut self.ranges);
                }
            }
        }
        Ok(promoted)
    }

    /// Preserving history is not a CPU store. GPU arming/publication must not
    /// remove WP or manufacture native dirty epochs before real CPU access.
    fn preserve(&mut self, addr: u64, size: u64) -> io::Result<()> {
        if size == 0 {
            return Ok(());
        }
        let end = addr
            .checked_add(size)
            .ok_or_else(|| io::Error::other("COW write overflow"))?;
        self.generations.retain(|entry| entry.strong_count() != 0);
        let generations: Vec<_> = self.generations.iter().filter_map(Weak::upgrade).collect();
        if generations.is_empty() {
            return Ok(());
        }
        let mut copies = Vec::with_capacity(READ_BATCH_LIMIT);
        for (lo, hi, sync) in self.spans(addr & !(PAGE_SIZE - 1), round_end(end)?) {
            if !sync {
                continue;
            }
            for page in (lo..hi).step_by(PAGE_SIZE as usize) {
                let mut pending = Vec::new();
                let mut source = None;
                for generation in &generations {
                    if let Some(at) = generation.page_source(page) {
                        if generation.saved(page)?.is_none() {
                            source = Some(at);
                            pending.push(generation);
                        }
                    }
                }
                if let Some(source) = source {
                    copies.push(PreservedPage {
                        page,
                        source,
                        bytes: vec![0; PAGE_SIZE as usize],
                        owners: pending,
                    });
                    if copies.len() == READ_BATCH_LIMIT {
                        preserve_batch(&mut copies)?;
                    }
                }
            }
        }
        preserve_batch(&mut copies)
    }

    pub(super) fn before_write(&mut self, fd: i32, addr: u64, size: u64) -> io::Result<()> {
        self.preserve(addr, size)?;
        if size == 0 {
            return Ok(());
        }
        let end = addr
            .checked_add(size)
            .ok_or_else(|| io::Error::other("COW write overflow"))?;
        for (lo, hi, sync) in self.spans(addr & !(PAGE_SIZE - 1), round_end(end)?) {
            if !sync {
                continue;
            }
            // Only an admitted native/host CPU write removes WP. Record its
            // watch reset so the next observation re-arms these exact pages.
            self.dirty.extend((lo..hi).step_by(PAGE_SIZE as usize));
            native_watch::write_protect(fd, lo, hi - lo, false)?;
        }
        Ok(())
    }
}

impl CpuGuard {
    pub(super) fn watch_spans(&self, addr: u64, size: u64) -> io::Result<Vec<(u64, u64, bool)>> {
        let end = addr
            .checked_add(size)
            .ok_or_else(|| io::Error::other("watch range overflow"))?;
        Ok(self.state()?.sync.spans(addr, end))
    }

    pub(super) fn arm_watch(&self, addr: u64, size: u64) -> io::Result<()> {
        let end = addr
            .checked_add(size)
            .ok_or_else(|| io::Error::other("watch arm overflow"))?;
        let state = self.state()?;
        for (lo, hi, sync) in state.sync.spans(addr, end) {
            native_watch::write_protect(self.fd(sync), lo, hi - lo, true)?;
        }
        Ok(())
    }

    pub(super) fn harvest_sync(&self, start: u64, end: u64) -> io::Result<Vec<u64>> {
        let mut state = self.state()?;
        let dirty: Vec<_> = state.sync.dirty.range(start..end).copied().collect();
        let mut runs: Vec<_> = dirty.iter().map(|&page| (page, page + PAGE_SIZE)).collect();
        merge(&mut runs);
        for (lo, hi) in runs {
            native_watch::write_protect(self.fd(true), lo, hi - lo, true)?;
        }
        for page in &dirty {
            state.sync.dirty.remove(page);
        }
        Ok(dirty)
    }

    pub(super) fn preserve_generations(&self, addr: u64, size: u64) -> io::Result<()> {
        self.state()?.sync.preserve(addr, size)
    }

    pub(super) fn prepare_generations(&self, ranges: &[(u64, u64)]) -> io::Result<Vec<(u64, u64)>> {
        if !self.is_active() {
            return Err(io::Error::other("native fault broker is not running"));
        }
        let mut state = self.state()?;
        let ranges = supported(&state.sync, &state.pages, ranges)?;
        state.sync.promote(self.fd(false), self.fd(true), &ranges)
    }

    pub(super) fn capture_generation(
        &self,
        mut mappings: Vec<GenerationMapping>,
    ) -> io::Result<(Arc<ReadGeneration>, Vec<(u64, u64)>)> {
        if !self.is_active() {
            return Err(io::Error::other("native fault broker is not running"));
        }
        let mut state = self.state()?;
        let mut all = Vec::new();
        for mapping in &mut mappings {
            // Keep exact byte bounds, but omit only GPU-owned pages that have
            // never been promoted. Already synchronous pages retain CPU holes.
            mapping.ranges = supported_exact(&state.sync, &state.pages, &mapping.ranges)?;
            for &(lo, hi) in &mapping.ranges {
                all.push((lo & !(PAGE_SIZE - 1), round_end(hi)?));
            }
        }
        merge(&mut all);
        let promoted = state.sync.promote(self.fd(false), self.fd(true), &all)?;
        for &(lo, hi) in &all {
            if let Err(error) = native_watch::write_protect(self.fd(true), lo, hi - lo, true) {
                if !promoted.is_empty() {
                    eprintln!(
                        "memory: native COW capture failed after promotion, before proof invalidation: {error}"
                    );
                    std::process::abort();
                }
                return Err(error);
            }
        }
        let generation = Arc::new(ReadGeneration::new(mappings));
        state
            .sync
            .generations
            .retain(|entry| entry.strong_count() != 0);
        state.sync.generations.push(Arc::downgrade(&generation));
        Ok((generation, promoted))
    }

    pub(super) fn read_generation(
        &self,
        generation: &ReadGeneration,
        addr: u64,
        size: u64,
    ) -> io::Result<Option<Arc<Vec<u8>>>> {
        let end = addr
            .checked_add(size)
            .ok_or_else(|| io::Error::other("generation read overflow"))?;
        let _state = self.state()?;
        let count =
            usize::try_from(size).map_err(|_| io::Error::other("generation read too large"))?;
        let mut bytes = vec![0; count];
        let mut at = addr;
        while at < end {
            let page = at & !(PAGE_SIZE - 1);
            let offset = (at - page) as usize;
            let count = (end - at).min(PAGE_SIZE - (at - page)) as usize;
            let out = &mut bytes[(at - addr) as usize..(at - addr) as usize + count];
            if let Some(saved) = generation.saved(page)? {
                out.copy_from_slice(&saved[offset..offset + count]);
            } else {
                let Some(source) = generation.page_source(page) else {
                    return Ok(None);
                };
                if !HostMap::read(source + offset as u64, out) {
                    return Err(io::Error::other("unmodified CPU generation read failed"));
                }
            }
            at += count as u64;
        }
        Ok(Some(Arc::new(bytes)))
    }
}

fn supported(
    sync: &Synchronous,
    guarded: &std::collections::BTreeMap<u64, u64>,
    ranges: &[(u64, u64)],
) -> io::Result<Vec<(u64, u64)>> {
    let exact = supported_exact(sync, guarded, ranges)?;
    let mut pages = exact
        .into_iter()
        .map(|(lo, hi)| Ok((lo & !(PAGE_SIZE - 1), round_end(hi)?)))
        .collect::<io::Result<Vec<_>>>()?;
    merge(&mut pages);
    Ok(pages)
}

fn supported_exact(
    sync: &Synchronous,
    guarded: &std::collections::BTreeMap<u64, u64>,
    ranges: &[(u64, u64)],
) -> io::Result<Vec<(u64, u64)>> {
    let mut result = Vec::new();
    let mut skipped = 0;
    for &(lo, hi) in ranges {
        let mut at = lo;
        for (&page, _) in guarded.range((lo & !(PAGE_SIZE - 1))..round_end(hi)?) {
            if sync.contains(page) {
                continue;
            }
            if at < page {
                result.push((at, page));
            }
            at = hi.min(page + PAGE_SIZE);
            skipped += 1;
        }
        if at < hi {
            result.push((at, hi));
        }
    }
    if skipped != 0 {
        eprintln!(
            "memory: CPU generation excludes {skipped} GPU-guarded pages not prepared before GPU use"
        );
    }
    Ok(result)
}

fn round_end(end: u64) -> io::Result<u64> {
    end.checked_add(PAGE_SIZE - 1)
        .map(|end| end & !(PAGE_SIZE - 1))
        .ok_or_else(|| io::Error::other("generation page overflow"))
}

fn merge(ranges: &mut Vec<(u64, u64)>) {
    ranges.sort_unstable();
    let mut used = 0;
    for i in 0..ranges.len() {
        let (lo, hi) = ranges[i];
        if used != 0 && lo <= ranges[used - 1].1 {
            ranges[used - 1].1 = ranges[used - 1].1.max(hi);
        } else {
            ranges[used] = (lo, hi);
            used += 1;
        }
    }
    ranges.truncate(used);
}
