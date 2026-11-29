use super::*;

impl State {
    /// One generation was armed inside one canonical mapping. Join full
    /// adjacent staging slices only after rechecking every page's receipt.
    pub(super) fn publish_run<const DETACHED: bool>(
        &mut self,
        memory: &mut memory::AddressSpace,
        releases: &residency::HostReleases,
        guard: &memory::CpuGuard,
        source: &Published,
        pages: &[PageBytes],
    ) -> Result<usize, BootFault> {
        if pages.len() < 2 {
            return Ok(0);
        }
        let first = &pages[0].work;
        let [(0, patch)] = first.patches.as_slice() else {
            return Ok(0);
        };
        let base = first.address;
        let mut end = base;
        let mut cursor = patch.start;
        for page in pages {
            let w = &page.work;
            if w.address != end
                || w.generation != first.generation
                || !w.direct.is_empty()
                || page.masked.is_some()
                || self.guards.at(end) != Some(&first.generation)
                || self.versions.at(end) != Some(&w.submission)
                || (DETACHED && self.pending_publication_overlap(end..end + PAGE_SIZE))
            {
                break;
            }
            let [(0, next)] = w.patches.as_slice() else {
                break;
            };
            if next.start != cursor
                || next.len() != PAGE_SIZE as usize
                || (patch.start < source.split && next.end > source.split)
            {
                break;
            }
            end += PAGE_SIZE;
            cursor = next.end;
        }
        let n = ((end - base) / PAGE_SIZE) as usize;
        if n < 2 {
            return Ok(0);
        }
        memory
            .canonical_write(GuestAddr::new(base), source.slice(patch.start..cursor))
            .map_err(mem)?;
        if !guard
            .release(base, end - base, first.generation)
            .map_err(fault)?
        {
            return Err(fault((
                "NVN CPU guard changed before bulk publication",
                base,
            )));
        }
        self.published_range(releases, base..end)?;
        Ok(n)
    }

    pub(super) fn published_range(
        &mut self,
        releases: &residency::HostReleases,
        span: Range<u64>,
    ) -> Result<(), BootFault> {
        let mut releases = releases.lock();
        for (range, owner) in self.raw.overlaps(span.clone()) {
            if owner.0.has_mapped_raw() {
                let raw = owner.0.cpu_slice(range.start, range.end - range.start)?;
                let phys = raw.address()..raw.address() + raw.size();
                releases.ranges.remove(phys.clone());
                if owner.0.is_direct_coherent() {
                    raw_words::clear_direct_shadows(&phys);
                }
            }
        }
        drop(releases);
        self.forget_published(span);
        Ok(())
    }

    pub(super) fn forget_published(&mut self, span: Range<u64>) {
        self.guards.remove(span.clone());
        self.versions.remove(span.clone());
        self.raw.remove(span.clone());
        self.direct_writes.remove(span.clone());
        raw_words::clear_direct_shadows_by_cpu(&span);
        if span.end - span.start == PAGE_SIZE {
            self.images.remove(&span.start);
        } else {
            self.images.extract_if(span, |_, _| true).for_each(drop);
        }
    }
}
