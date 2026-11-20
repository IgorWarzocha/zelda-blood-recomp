use super::*;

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
