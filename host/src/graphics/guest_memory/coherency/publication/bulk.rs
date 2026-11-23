use super::*;

impl State {
    /// One generation was armed inside one canonical mapping. Join full
    /// adjacent staging slices only after rechecking every page's receipt.
    pub(super) fn publish_run(
        &mut self,
        memory: &mut memory::AddressSpace,
        aliases: &mut residency::Aliases,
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
        self.published_range(aliases, base..end)?;
        Ok(n)
    }

    pub(super) fn published_range(
        &mut self,
        aliases: &mut residency::Aliases,
        span: Range<u64>,
    ) -> Result<(), BootFault> {
        self.guards.remove(span.clone());
        self.versions.remove(span.clone());
        for (range, owner) in self.raw.overlaps(span.clone()) {
            if owner.0.has_mapped_raw() {
                aliases.discard_host_release(
                    &owner.0.cpu_slice(range.start, range.end - range.start)?,
                );
            }
        }
        self.raw.remove(span.clone());
        if let Some(trace) = &aliases.postprocess_lineage {
            trace.cpu_publish(&span);
        }
        if span.end - span.start == PAGE_SIZE {
            self.images.remove(&span.start);
        } else {
            self.images.extract_if(span, |_, _| true).for_each(drop);
        }
        Ok(())
    }
}
