//! Permanent scoped synchronous-WP promotion and sparse pre-write retention.
use super::{
    CpuGuard, HostMap, PAGE_SIZE,
    cpu_io::READ_BATCH_LIMIT,
    cpu_watch::{GenerationMapping, ReadGeneration},
    native_watch,
};
use std::{
    io,
    sync::{Arc, Weak},
};

mod dirty;

#[derive(Default)]
pub(super) struct Synchronous {
    ranges: Vec<(u64, u64)>,
    dirty: dirty::DirtyRanges,
    // Conservative PTE permission state, separate from unharvested writes.
    writable: dirty::DirtyRanges,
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

    fn covers(&self, lo: u64, hi: u64) -> bool {
        let next = self.ranges.partition_point(|&(start, _)| start <= lo);
        next != 0 && hi <= self.ranges[next - 1].1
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
        // Both capture and preparation already supplied a normalized page
        // union. Only genuinely new asynchronous gaps need migration.
        debug_assert!(ranges.windows(2).all(|pair| pair[0].1 < pair[1].0));
        let mut promoted = Vec::new();
        for &(lo, hi) in ranges {
            if self.covers(lo, hi) {
                continue;
            }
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
                    self.writable.remove(start, end);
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
        let start = addr & !(PAGE_SIZE - 1);
        let end = round_end(end)?;
        let mut generations = Vec::new();
        let mut needed = Vec::new();
        let mut failure = None;
        self.generations.retain(|entry| {
            let Some(generation) = entry.upgrade() else {
                return false;
            };
            if !generation.needs_preservation() {
                return false;
            }
            if failure.is_none() {
                match generation.pending_ranges(start, end) {
                    Ok(pending) if !pending.is_empty() => {
                        needed.extend_from_slice(&pending);
                        generations.push((generation, pending));
                    }
                    Ok(_) => {}
                    Err(error) => failure = Some(error),
                }
            }
            true
        });
        if let Some(error) = failure {
            return Err(error);
        }
        if needed.is_empty() {
            return Ok(());
        }
        // The index changes only after a successful original-page copy under
        // this history lock. Fully saved generations require no page walk or
        // per-page mutex/search on later GPU arms and canonical mutations.
        merge(&mut needed);
        let mut copies = Vec::with_capacity(READ_BATCH_LIMIT);
        for (first, end) in needed {
            for (lo, hi, sync) in self.spans(first, end) {
                if !sync {
                    continue;
                }
                for page in (lo..hi).step_by(PAGE_SIZE as usize) {
                    let mut owners = Vec::new();
                    let mut source = None;
                    for (generation, pending) in &generations {
                        let next = pending.partition_point(|&(lo, _)| lo <= page);
                        if next != 0 && page < pending[next - 1].1 {
                            source =
                                Some(generation.page_source(page).expect(
                                    "pending CPU page retains its original capture mapping",
                                ));
                            owners.push(generation);
                        }
                    }
                    if let Some(source) = source {
                        copies.push(PreservedPage {
                            page,
                            source,
                            bytes: vec![0; PAGE_SIZE as usize],
                            owners,
                        });
                        if copies.len() == READ_BATCH_LIMIT {
                            preserve_batch(&mut copies)?;
                        }
                    }
                }
            }
        }
        preserve_batch(&mut copies)
    }

    pub(super) fn before_write(&mut self, fd: i32, addr: u64, size: u64) -> io::Result<()> {
        // Only an admitted native/host CPU write removes WP. The pending
        // record is what the next observation re-arms.
        self.note_pending_write(addr, size)?;
        if size == 0 {
            return Ok(());
        }
        let end = addr
            .checked_add(size)
            .ok_or_else(|| io::Error::other("COW write overflow"))?;
        for (lo, hi, sync) in self.spans(addr & !(PAGE_SIZE - 1), round_end(end)?) {
            if sync {
                native_watch::write_protect(fd, lo, hi - lo, false)?;
            }
        }
        Ok(())
    }

    /// A synchronous minor fault has not retired its store. Preserve history
    /// and remember the page; the caller installs a writable PTE. Write
    /// protection here would fault that same store again.
    pub(super) fn note_pending_write(&mut self, addr: u64, size: u64) -> io::Result<()> {
        self.preserve(addr, size)?;
        if size == 0 {
            return Ok(());
        }
        let end = addr
            .checked_add(size)
            .ok_or_else(|| io::Error::other("COW write overflow"))?;
        for (lo, hi, sync) in self.spans(addr & !(PAGE_SIZE - 1), round_end(end)?) {
            if sync {
                self.dirty.insert(lo, hi);
                self.writable.insert(lo, hi);
            }
        }
        Ok(())
    }

    fn protect_writable(&mut self, fd: i32, start: u64, end: u64) -> io::Result<()> {
        for (lo, hi) in self.writable.intersections(start, end) {
            native_watch::write_protect(fd, lo, hi - lo, true)?;
            // A failed or partial ioctl leaves its entire interval pending.
            // Successful protection does not consume unharvested dirty epochs.
            self.writable.remove(lo, hi);
        }
        Ok(())
    }

    pub(super) fn pages_revoked(&mut self, start: u64, end: u64) {
        // Called under history ownership after successful PTE revocation.
        // Native writes still require the broker before a writable PTE returns.
        self.writable.remove(start, end);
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
        let mut state = self.state()?;
        for (lo, hi, sync) in state.sync.spans(addr, end) {
            // Explicit topology/permission changes require a real re-arm.
            // Record uncertainty before an ioctl that may only partly succeed.
            if sync {
                state.sync.writable.insert(lo, hi);
            }
            native_watch::write_protect(self.fd(sync), lo, hi - lo, true)?;
            if sync {
                state.sync.writable.remove(lo, hi);
            }
        }
        Ok(())
    }

    pub(super) fn harvest_sync(&self, start: u64, end: u64) -> io::Result<Vec<(u64, u64)>> {
        let mut state = self.state()?;
        let dirty = state.sync.dirty.intersections(start, end);
        for &(lo, hi) in &dirty {
            state.sync.protect_writable(self.fd(true), lo, hi)?;
        }
        state.sync.dirty.remove(start, end);
        Ok(dirty)
    }

    pub(super) fn preserve_generations(&self, addr: u64, size: u64) -> io::Result<()> {
        self.state()?.sync.preserve(addr, size)
    }

    /// A pinned host copy will store through guest PTEs after releasing
    /// AddressSpace. Preserve history, then admit its unguarded synchronous
    /// destination pages in runs instead of faulting the copy on each page.
    pub(super) fn preserve_copy_write(&self, addr: u64, size: u64) -> io::Result<()> {
        if size == 0 {
            return Ok(());
        }
        let end = round_end(
            addr.checked_add(size)
                .ok_or_else(|| io::Error::other("CPU copy write overflow"))?,
        )?;
        let mut state = self.state()?;
        state.sync.preserve(addr, size)?;
        let mut protected = Vec::new();
        let start = addr & !(PAGE_SIZE - 1);
        let first = state.sync.ranges.partition_point(|&(_, hi)| hi <= start);
        // This locked, sorted owner already identifies the selected spans;
        // nonsynchronous gaps do not need an intermediate allocation.
        for &(lo, hi) in &state.sync.ranges[first..] {
            if lo >= end {
                break;
            }
            for (first, limit) in state.sync.writable.gaps(lo.max(start), hi.min(end)) {
                protected.extend(state.pages.gaps(first, limit));
            }
        }
        // Captures, permission changes and GPU revocation update this ledger
        // under the same owner. Already-writable pages need no ioctl, even if
        // old dirty records remain. Saved history alone says nothing about WP.
        for (start, end) in protected {
            // Account stores before WP release, including any partially
            // successful ioctl. Retain history and dirtiness on failure; no
            // copy executes and no GPU guard or missing PTE is released here.
            state.sync.dirty.insert(start, end);
            state.sync.writable.insert(start, end);
            native_watch::write_protect(self.fd(true), start, end - start, false)?;
        }
        Ok(())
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
            if let Err(error) = state.sync.protect_writable(self.fd(true), lo, hi) {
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
        state.sync.generations.retain(|entry| {
            entry
                .upgrade()
                .is_some_and(|owner| owner.needs_preservation())
        });
        if generation.needs_preservation() {
            state.sync.generations.push(Arc::downgrade(&generation));
        }
        Ok((generation, promoted))
    }

    pub(crate) fn read_generation(
        &self,
        generation: &ReadGeneration,
        addr: u64,
        size: u64,
    ) -> io::Result<Option<Arc<Vec<u8>>>> {
        addr.checked_add(size)
            .ok_or_else(|| io::Error::other("generation read overflow"))?;
        let count =
            usize::try_from(size).map_err(|_| io::Error::other("generation read too large"))?;
        let mut bytes = vec![0; count];
        self.check_healthy()?;
        if !generation.read_saved(addr, &mut bytes)? {
            // Canonical bytes still need their pre-write history boundary.
            // Allocation and reads of already-retained pages do not.
            let _state = self.state()?;
            if !generation.read_into(addr, &mut bytes)? {
                return Ok(None);
            }
        }
        self.check_healthy()?;
        Ok(Some(Arc::new(bytes)))
    }
}

fn supported(
    sync: &Synchronous,
    guarded: &super::guard::pages::GuardedPages,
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
    guarded: &super::guard::pages::GuardedPages,
    ranges: &[(u64, u64)],
) -> io::Result<Vec<(u64, u64)>> {
    let mut result = Vec::new();
    let mut skipped = 0;
    for &(lo, hi) in ranges {
        let first_page = lo & !(PAGE_SIZE - 1);
        let last_page = round_end(hi)?;
        if sync.covers(first_page, last_page) {
            // Even a GPU-guarded page can keep exact CPU holes once the
            // synchronous pre-write path was installed for the whole page.
            result.push((lo, hi));
            continue;
        }
        let mut at = lo;
        for (first, end) in guarded.intersections(first_page, last_page) {
            for (start, end, synchronous) in sync.spans(first, end) {
                if synchronous {
                    continue;
                }
                if at < start {
                    result.push((at, start));
                }
                at = hi.min(end);
                skipped += (end - start) / PAGE_SIZE;
            }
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
