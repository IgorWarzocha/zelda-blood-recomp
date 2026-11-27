use super::*;

pub(super) fn lend_packed_raw(
    pages: &mut [PendingPage],
    spans: &[nvn::PhysicalSlice],
    visible: &residency::Intervals<residency::HostVisible>,
) -> Result<bool, BootFault> {
    let mut spans = spans.iter().peekable();
    let mut base = 0;
    // append_read produced the same ordered packed offsets and coalesced
    // source spans, so each patch must be wholly inside one source.
    for page in pages.iter_mut() {
        for (at, patch) in &page.patches {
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
            if !append_loan(visible, &page.submission, *at, &span, &mut page.direct)? {
                return Ok(false);
            }
        }
    }
    for page in pages {
        page.patches = Vec::new();
    }
    Ok(true)
}

pub(super) fn append_loan(
    ranges: &residency::Intervals<residency::HostVisible>,
    writer: &WriteReceipt,
    at: usize,
    span: &nvn::PhysicalSlice,
    patches: &mut Vec<DirectPatch>,
) -> Result<bool, BootFault> {
    let start = span.address();
    let end = add(start, span.size())?;
    let mut cursor = start;
    for (part, release) in ranges.overlaps(start..end) {
        if cursor != part.start || !release.receipt().same_timeline(&writer.0) {
            return Ok(false);
        }
        let offset = part.start - start;
        DirectPatch::append(
            patches,
            at + offset as usize,
            span.slice(offset, part.end - part.start).map_err(fault)?,
            release,
            Some(&writer.0),
        )?;
        cursor = part.end;
    }
    Ok(cursor == end)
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
        let releases = self.host_visible.lock();
        for (part, visible) in releases.ranges.overlaps(start..end) {
            if cursor < part.start {
                gaps.push(
                    span.slice(cursor - start, part.start - cursor)
                        .map_err(fault)?,
                );
            }
            let offset = part.start - start;
            let retained = span.slice(offset, part.end - part.start).map_err(fault)?;
            DirectPatch::append(patches, at + offset as usize, retained, visible, None)?;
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
    pub(super) fn append(
        patches: &mut Vec<Self>,
        at: usize,
        span: nvn::PhysicalSlice,
        release: &residency::HostVisible,
        writer: Option<&nvn::Submission>,
    ) -> Result<(), BootFault> {
        // One coalesced alias release may cover several exact earlier points.
        // Retain point boundaries instead of widening their readiness to the tail.
        let offsets = release.receipt().host_observation_boundaries(&span);
        if offsets.is_empty() {
            let point = writer.and_then(|writer| release.native_observation(&span, writer));
            patches.push(Self {
                at,
                span,
                release: release.clone(),
                point,
            });
            return Ok(());
        }
        let mut lo = 0;
        for hi in offsets.into_iter().chain(std::iter::once(span.size())) {
            let part = span.slice(lo, hi - lo).map_err(fault)?;
            let point = writer.and_then(|writer| release.native_observation(&part, writer));
            patches.push(Self {
                at: at + lo as usize,
                span: part,
                release: release.clone(),
                point,
            });
            lo = hi;
        }
        Ok(())
    }

    pub(super) fn observation(&self) -> nvn::HostObservation {
        self.point
            .clone()
            .unwrap_or_else(|| self.release.receipt().clone().into())
    }

    pub(super) fn range(&self) -> Range<u64> {
        self.span.address()..self.span.address() + self.span.size()
    }
}

impl State {
    pub(super) fn publish_direct_page(
        &mut self,
        memory: &mut memory::AddressSpace,
        releases: &residency::HostReleases,
        guard: &memory::CpuGuard,
        (address, generation): (u64, u64),
        patches: &[DirectPatch],
    ) -> Result<bool, BootFault> {
        // The authority owner guards this page, but alias damage can revoke
        // a physical release. Keep its ledger loan through the mapped copy.
        let mut visible = releases.lock();
        if patches.iter().any(|patch| {
            let expected = patch.range();
            !visible
                .ranges
                .overlaps(expected.clone())
                .next()
                .is_some_and(|(part, current)| part == expected && current == &patch.release)
        }) {
            return Ok(false);
        }
        publish_direct(memory, address, patches)?;
        for patch in patches {
            visible.ranges.remove(patch.range());
        }
        let lineage = visible.lineage.clone();
        drop(visible);
        if !guard
            .release(address, PAGE_SIZE, generation)
            .map_err(fault)?
        {
            return Err(fault(("NVN CPU guard changed before publication", address)));
        }
        let page = address..address + PAGE_SIZE;
        self.forget_published(page.clone());
        if let Some(trace) = lineage {
            trace.cpu_publish(&page);
        }
        Ok(true)
    }
}

fn publish_direct(
    memory: &mut memory::AddressSpace,
    page: u64,
    patches: &[DirectPatch],
) -> Result<(), BootFault> {
    // The caller checked completed releases and excludes intersecting writers
    // via the SDK owner or the live release ledger throughout this copy.
    // A point's acquire must run on the CPU that reads its mapped bytes,
    // including when readiness and the copy use different broker lanes.
    for patch in patches {
        if let Some(point) = &patch.point
            && !point.completed().map_err(fault)?
        {
            return Err(fault("accepted native host point became incomplete"));
        }
    }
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
