//! Permanent scoped synchronous-WP promotion and sparse pre-write retention.
use super::{
    CpuGuard, PAGE_SIZE,
    cpu_watch::{GenerationMapping, ReadGeneration},
    native_watch,
};
use std::{io, mem::MaybeUninit, sync::Arc};

mod dirty;
mod generations;
mod preservation;
mod receipts;
mod source_pilot;
mod spans;

#[derive(Default)]
pub(super) struct Synchronous {
    ranges: Vec<(u64, u64)>,
    dirty: dirty::DirtyRanges,
    // Conservative PTE permission state, separate from unharvested writes.
    writable: dirty::DirtyRanges,
    generations: generations::PendingGenerations,
    source_readers: receipts::Readers,
    promoted_bytes: u64,
    copied_generation_bytes: u64,
    source_pilot: Option<source_pilot::Activity>,
}

impl Synchronous {
    pub(super) fn generation_usage(&self) -> (u64, u64) {
        (self.promoted_bytes, self.copied_generation_bytes)
    }

    pub(super) fn contains(&self, page: u64) -> bool {
        let next = self.ranges.partition_point(|&(lo, _)| lo <= page);
        next != 0 && page < self.ranges[next - 1].1
    }

    fn covers(&self, lo: u64, hi: u64) -> bool {
        let next = self.ranges.partition_point(|&(start, _)| start <= lo);
        next != 0 && hi <= self.ranges[next - 1].1
    }

    pub(super) fn spans(&self, lo: u64, hi: u64) -> spans::Spans<'_> {
        spans::Spans::new(&self.ranges, lo, hi)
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
            // Promotion mutates this very interval owner. Keep its original
            // partition until every selected registration transition finishes.
            let spans: Vec<_> = self.spans(lo, hi).collect();
            for (start, end, sync) in spans {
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
                    self.promoted_bytes += end - start;
                    self.insert_promoted(start, end);
                    self.writable.remove(start, end);
                }
            }
        }
        Ok(promoted)
    }

    fn insert_promoted(&mut self, mut start: u64, mut end: u64) {
        // The promotion fills a gap in the sorted registration records.
        // Merge only its touching neighbours, not the rest of the address space.
        let first = self.ranges.partition_point(|&(_, hi)| hi < start);
        let limit = self.ranges.partition_point(|&(lo, _)| lo <= end);
        if first < limit {
            start = start.min(self.ranges[first].0);
            end = end.max(self.ranges[limit - 1].1);
        }
        self.ranges.splice(first..limit, [(start, end)]);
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
        for (lo, hi, sync) in
            spans::Spans::new(&self.ranges, addr & !(PAGE_SIZE - 1), round_end(end)?)
        {
            if sync {
                self.expire_first_write(lo, hi);
                self.dirty.insert(lo, hi);
                self.writable.insert(lo, hi);
            }
        }
        Ok(())
    }

    fn protect_writable(&mut self, fd: i32, start: u64, end: u64) -> io::Result<()> {
        for (lo, hi) in self.writable.intersections(start, end) {
            let pilot = self
                .source_pilot
                .as_mut()
                .and_then(|pilot| pilot.protection(lo, hi));
            native_watch::write_protect(fd, lo, hi - lo, true)?;
            if let Some((pilot, pages, started)) = pilot {
                pilot.reprotected(pages, started);
            }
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

    pub(super) fn harvest_source_cut(
        &mut self,
        fd: i32,
        start: u64,
        end: u64,
    ) -> io::Result<Vec<(u64, u64)>> {
        self.protect_writable(fd, start, end)?;
        let dirty = self.dirty.intersections(start, end);
        self.dirty.remove(start, end);
        Ok(dirty)
    }
}

impl CpuGuard {
    pub(super) fn watch_spans(&self, addr: u64, size: u64) -> io::Result<Vec<(u64, u64, bool)>> {
        let end = addr
            .checked_add(size)
            .ok_or_else(|| io::Error::other("watch range overflow"))?;
        Ok(self.state()?.sync.spans(addr, end).collect())
    }

    /// Observe revoked asynchronous pages at this history-locked cut instead
    /// of querying their absent guest PTEs. Arming holds history through PTE
    /// revocation; publication, rollback and broker finish_event hold it through
    /// PTE resume and removal. This cut cannot see a resumed page as guarded.
    /// The caller holds AddressSpace, so arming's post-revocation source-epoch
    /// invalidation is already committed. A broker resume/store after this cut
    /// is a post-observation write, just as after an ordinary page-table scan;
    /// this is not a lease that extends the caller's freshness period.
    /// Keep synchronous spans: their pre-revocation dirty ledger survives PTE
    /// removal and must still publish every pending write to the source epochs.
    pub(super) fn harvest_spans(&self, addr: u64, size: u64) -> io::Result<Vec<(u64, u64, bool)>> {
        let end = addr
            .checked_add(size)
            .ok_or_else(|| io::Error::other("watch range overflow"))?;
        let state = self.state()?;
        let mut spans = state.sync.spans(addr, end).peekable();
        // Synchronous dirtiness survives PTE revocation, so an entirely
        // synchronous observation needs no GPU-guard catalogue query at all.
        if spans.peek().is_some_and(|&(_, hi, sync)| sync && hi == end) {
            return Ok(spans.collect());
        }
        let mut guarded = state.pages.intersections(addr, end).peekable();
        if guarded.peek().is_none() {
            return Ok(spans.collect());
        }
        let mut observed = Vec::new();
        for (lo, hi, synchronous) in spans {
            if synchronous {
                observed.push((lo, hi, true));
            } else {
                let mut at = lo;
                while let Some(&(start, end)) = guarded.peek() {
                    if start >= hi {
                        break;
                    }
                    if at < start {
                        observed.push((at, start, false));
                    }
                    at = at.max(end);
                    if end > hi {
                        // The same revocation can cover a later async span.
                        break;
                    }
                    guarded.next();
                }
                if at < hi {
                    observed.push((at, hi, false));
                }
            }
        }
        Ok(observed)
    }

    pub(super) fn arm_watch(&self, addr: u64, size: u64) -> io::Result<()> {
        let end = addr
            .checked_add(size)
            .ok_or_else(|| io::Error::other("watch arm overflow"))?;
        let mut state = self.state()?;
        let Synchronous {
            ranges, writable, ..
        } = &mut state.sync;
        for (lo, hi, sync) in spans::Spans::new(ranges, addr, end) {
            // Explicit topology/permission changes require a real re-arm.
            // Record uncertainty before an ioctl that may only partly succeed.
            if sync {
                writable.insert(lo, hi);
            }
            native_watch::write_protect(self.fd(sync), lo, hi - lo, true)?;
            if sync {
                writable.remove(lo, hi);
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
            state.sync.expire_first_write(start, end);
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
        self.register_generation(&mut state.sync, mappings, &all)
    }

    pub(super) fn capture_cpu_owned_generation(
        &self,
        mapping: GenerationMapping,
        start: u64,
        end: u64,
        promotion_limit: u64,
    ) -> io::Result<Option<(Arc<ReadGeneration>, Vec<(u64, u64)>)>> {
        if !self.is_active() {
            return Ok(None);
        }
        let mut state = self.state()?;
        if state.pages.overlaps(start, end) {
            return Ok(None);
        }
        if !state.sync.covers(start, end) {
            let promote: u64 = state
                .sync
                .spans(start, end)
                .filter(|&(_, _, sync)| !sync)
                .map(|(lo, hi, _)| hi - lo)
                .sum();
            if state.sync.promoted_bytes.saturating_add(promote) > promotion_limit {
                return Ok(None);
            }
        }
        self.register_generation(&mut state.sync, vec![mapping], &[(start, end)])
            .map(Some)
    }

    fn register_generation(
        &self,
        sync: &mut Synchronous,
        mappings: Vec<GenerationMapping>,
        all: &[(u64, u64)],
    ) -> io::Result<(Arc<ReadGeneration>, Vec<(u64, u64)>)> {
        let promoted = sync.promote(self.fd(false), self.fd(true), all)?;
        for &(lo, hi) in all {
            if let Err(error) = sync.protect_writable(self.fd(true), lo, hi) {
                if !promoted.is_empty() {
                    eprintln!(
                        "memory: native COW capture failed after promotion, before proof invalidation: {error}"
                    );
                    std::process::abort();
                }
                return Err(error);
            }
        }
        let generation = sync.generations.capture(mappings, all);
        Ok((generation, promoted))
    }

    pub(crate) fn read_generation(
        &self,
        generation: &ReadGeneration,
        addr: u64,
        out: &mut [MaybeUninit<u8>],
    ) -> io::Result<bool> {
        addr.checked_add(out.len() as u64)
            .ok_or_else(|| io::Error::other("generation read overflow"))?;
        self.check_healthy()?;
        if !generation.read_saved(addr, out)? {
            // Canonical bytes still need their pre-write history boundary.
            // Allocation and reads of already-retained pages do not.
            let _state = self.state()?;
            if !generation.read_into(addr, out)? {
                return Ok(false);
            }
        }
        self.check_healthy()?;
        Ok(true)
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
