use super::*;

impl residency::Aliases {
    /// Release only uncovered bytes. A newer disjoint writer does not cancel
    /// the earlier receipt for the rest of the same original raw fragment.
    pub(super) fn raw_release_gaps(
        &self,
        span: &nvn::PhysicalSlice,
        gaps: &mut Vec<nvn::PhysicalSlice>,
    ) -> Result<(), BootFault> {
        let start = span.address();
        let end = start + span.size();
        let mut cursor = start;
        for (part, _) in self.host_release_parts(start..end) {
            if cursor < part.start {
                gaps.push(
                    span.slice(cursor - start, part.start - cursor)
                        .map_err(fault)?,
                );
            }
            cursor = part.end;
        }
        if cursor < end {
            gaps.push(span.slice(cursor - start, end - cursor).map_err(fault)?);
        }
        Ok(())
    }

    pub(super) fn collect_direct_patches(
        &self,
        span: &nvn::PhysicalSlice,
        at: usize,
        patches: &mut Vec<DirectPatch>,
    ) -> Result<bool, BootFault> {
        let start = span.address();
        let end = start + span.size();
        let mut cursor = start;
        for (part, release) in self.host_release_parts(start..end) {
            if cursor != part.start {
                break;
            }
            let offset = part.start - start;
            patches.push(DirectPatch {
                at: at + offset as usize,
                span: span.slice(offset, part.end - part.start).map_err(fault)?,
                release: release.clone(),
            });
            cursor = part.end;
        }
        Ok(cursor == end)
    }
}

pub(super) struct DirectPatch {
    pub(super) at: usize,
    pub(super) span: nvn::PhysicalSlice,
    pub(super) release: nvn::Submission,
}

impl DirectPatch {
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
