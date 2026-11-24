use super::*;

// Uncached BAR reads are not a substitute for bulk DMA. Only a bounded
// native fault with an existing broad release can bypass its queue trip.
pub(super) const FAULT_LOAN_BYTES: usize = 32 * 1024;
pub(super) const FAULT_LOAN_SPANS: usize = 64;

pub(super) fn lend_packed_raw(
    pages: &mut [PendingPage],
    spans: &[nvn::PhysicalSlice],
    aliases: &residency::Aliases,
) -> Result<(), BootFault> {
    let mut spans = spans.iter().peekable();
    let mut base = 0;
    // append_read produced the same ordered packed offsets and coalesced
    // source spans, so each patch must be wholly inside one source.
    for page in pages {
        for (at, patch) in std::mem::take(&mut page.patches) {
            while spans
                .peek()
                .is_some_and(|span| base + span.size() as usize <= patch.start)
            {
                base += spans.next().unwrap().size() as usize;
            }
            let span = spans
                .peek()
                .ok_or_else(|| fault("raw publication patch has no source span"))?;
            let offset = patch.start - base;
            let span = span
                .slice(offset as u64, patch.len() as u64)
                .map_err(fault)?;
            let release = aliases
                .host_observation(span.address()..span.address() + span.size())
                .ok_or_else(|| fault("raw loan lost its original release owner"))?;
            page.direct.push(DirectPatch { at, span, release, point: None });
        }
    }
    Ok(())
}

impl residency::Aliases {
    /// Split the exact source once into already admitted releases and gaps.
    /// A disjoint writer does not revoke the rest of a raw fragment.
    pub(super) fn collect_direct_patches(
        &self,
        span: &nvn::PhysicalSlice,
        at: usize,
        patches: &mut Vec<DirectPatch>,
        gaps: &mut Vec<nvn::PhysicalSlice>,
    ) -> Result<(), BootFault> {
        let start = span.address();
        let end = start + span.size();
        let mut cursor = start;
        for (part, release) in self.host_observation_parts(start..end) {
            if cursor < part.start {
                gaps.push(
                    span.slice(cursor - start, part.start - cursor)
                        .map_err(fault)?,
                );
            }
            let offset = part.start - start;
            let retained = span.slice(offset, part.end - part.start).map_err(fault)?;
            let mut lo = 0;
            // Coalesced release intervals may cover several earlier exact
            // points. Keep their byte boundaries even when alias authority
            // has one broad accepted release receipt.
            for hi in release.receipt().host_observation_boundaries(&retained)
                .into_iter().chain(std::iter::once(retained.size()))
            {
                patches.push(DirectPatch {
                    at: at + (offset + lo) as usize,
                    span: retained.slice(lo, hi - lo).map_err(fault)?,
                    release: release.clone(),
                    point: None,
                });
                lo = hi;
            }
            cursor = part.end;
        }
        if cursor < end {
            gaps.push(span.slice(cursor - start, end - cursor).map_err(fault)?);
        }
        Ok(())
    }
}

pub(super) struct DirectPatch {
    pub(super) at: usize,
    pub(super) span: nvn::PhysicalSlice,
    pub(super) release: residency::HostVisible,
    pub(super) point: Option<nvn::HostObservation>,
}

impl DirectPatch {
    pub(super) fn observation(&self) -> nvn::HostObservation {
        self.point.clone().unwrap_or_else(|| self.release.receipt().clone().into())
    }

    pub(super) fn range(&self) -> Range<u64> {
        self.span.address()..self.span.address() + self.span.size()
    }
}

pub(super) fn publish_direct(
    memory: &mut memory::AddressSpace,
    page: u64,
    patches: &[DirectPatch],
) -> Result<(), BootFault> {
    // The exact releases completed. Under the device owner the generation
    // and release identity were just rechecked, excluding later writers.
    let mut bytes = [0u8; PAGE_SIZE as usize];
    if let [patch] = patches {
        let out = &mut bytes[..patch.span.size() as usize];
        unsafe { patch.span.copy_host_raw(out) }.map_err(fault)?;
        return memory
            .canonical_write(GuestAddr::new(page + patch.at as u64), out)
            .map_err(mem);
    }
    let mut ranges = Vec::with_capacity(patches.len());
    for patch in patches {
        let range = patch.at..patch.at + patch.span.size() as usize;
        unsafe { patch.span.copy_host_raw(&mut bytes[range.clone()]) }.map_err(fault)?;
        ranges.push(range);
    }
    memory
        .canonical_write_ranges(GuestAddr::new(page), &bytes, &ranges)
        .map_err(mem)
}
