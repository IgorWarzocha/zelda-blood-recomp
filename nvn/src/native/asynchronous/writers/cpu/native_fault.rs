//! A real native buffer fault may publish adjacent dirty pages from the same
//! guarded producer in one readback. Only the faulting instruction is resumed.
use super::*;

pub(in crate::native::asynchronous) const FAULT_WINDOW: u64 = 16 * ::memory::PAGE_SIZE;

impl Runtime {
    pub(in crate::native::asynchronous) fn group_native_buffer_fault(
        &self,
        access: &CpuAccess,
        page: u64,
    ) -> Result<(), Error> {
        let Some(guard) = self.memory.lock().map_err(|_| Error::Argument)?.cpu_guard() else {
            return Ok(());
        };
        let Some(generation) = guard.generation(page) else {
            return Ok(());
        };
        let first_end = page
            .checked_add(::memory::PAGE_SIZE)
            .ok_or(Error::Argument)?;
        let mut end = first_end;
        while end - page < FAULT_WINDOW && guard.generation(end) == Some(generation) {
            end = end
                .checked_add(::memory::PAGE_SIZE)
                .ok_or(Error::Argument)?;
        }
        if end == first_end {
            return Ok(());
        }
        let extra = (first_end, end);
        let mut state = access.coordinator.lock()?;
        state.healthy()?;
        // Never add a producer, older publication, image materialisation or
        // waiting CPU access to the fault's prerequisites. Publish the larger
        // reservation atomically with these checks before taking any bytes.
        if state.intervals.latest([extra], None).is_some()
            || state.publications.latest([extra], None).is_some()
            || state.resident_textures.latest([extra], None).is_some()
            || state.canonical_read_conflict(&[extra])
            || state.accesses.iter().any(|(&id, a)| {
                id != access.id && a.ranges.iter().any(|&range| overlaps(range, extra))
            })
        {
            return Ok(());
        }
        let entry = state.accesses.get_mut(&access.id).ok_or(Error::Argument)?;
        if entry.after.is_some()
            || entry.publication_retentions != 0
            || entry.ranges.as_slice() != [(page, first_end)]
        {
            return Ok(());
        }
        entry.ranges[0].1 = end;
        drop(state);
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        static GROUPS: AtomicU64 = AtomicU64::new(0);
        static PAGES: AtomicU64 = AtomicU64::new(0);
        let pages = PAGES.fetch_add((end - page) / ::memory::PAGE_SIZE, Relaxed);
        let n = GROUPS.fetch_add(1, Relaxed) + 1;
        if n.is_power_of_two() {
            eprintln!(
                "nvn: native buffer fault groups={n} selected_pages={} (reservation coverage, not bytes transferred); adjacent PTEs remain guarded",
                pages + (end - page) / ::memory::PAGE_SIZE
            );
        }
        Ok(())
    }
}
