//! Fault admission retains its CPU reservation through checked publication.
use super::*;

impl Runtime {
    pub(in crate::native) fn native_gpu_guard_active(&self) -> bool {
        self.memory
            .lock()
            .expect("guest memory poisoned")
            .cpu_guard()
            .is_some_and(|guard| guard.is_active())
    }

    pub(in crate::native) fn arm_native_gpu_span(
        &self,
        span: crate::native::virtual_pool::Span,
    ) -> Result<(), Error> {
        if let Some(address) = span.cpu_address {
            // Publish page-granular admission before touching the PTE. A
            // reservation arriving after this must wait for this prefix;
            // an earlier CPU owner must finish before revocation.
            self.pending_gpu_spans(&[span])?;
            let mut memory = self.memory.lock().map_err(|_| Error::Argument)?;
            if memory.cpu_guard().is_some_and(|g| g.is_active()) {
                memory
                    .arm_gpu_write(::memory::GuestAddr::new(address), span.size)
                    .map_err(|e| Error::Unsupported(format!("native GPU ownership guard: {e}")))?;
            }
        }
        Ok(())
    }

    pub(super) fn cpu_access_has_guarded_pages(&self, access: &CpuAccess) -> Result<bool, Error> {
        let ranges = self.cpu_access_ranges(access)?;
        let memory = self.memory.lock().map_err(|_| Error::Argument)?;
        Ok(memory.cpu_guard().is_some_and(|guard| {
            ranges
                .iter()
                .any(|&(address, size)| guard.overlaps(address, size))
        }))
    }

    pub(super) fn native_visibility_pages(
        &self,
        ranges: &[(u64, u64)],
    ) -> Result<(Vec<(u64, u64)>, Vec<(::memory::CpuGuard, u64, u64)>), Error> {
        let guard = self.memory.lock().map_err(|_| Error::Argument)?.cpu_guard();
        let mut pages = std::collections::BTreeSet::new();
        for &(address, size) in ranges {
            let end = address.checked_add(size).ok_or(Error::Argument)?;
            for page in
                ((address & !(::memory::PAGE_SIZE - 1))..end).step_by(::memory::PAGE_SIZE as usize)
            {
                pages.insert(page);
            }
        }
        let mut guards = Vec::new();
        for &page in &pages {
            if let Some(guard) = &guard
                && let Some(generation) = guard.generation(page)
            {
                guards.push((guard.clone(), page, generation));
            }
        }
        let mut ranges: Vec<(u64, u64)> = Vec::new();
        for page in pages {
            if let Some(last) = ranges.last_mut().filter(|last| last.0 + last.1 == page) {
                last.1 += ::memory::PAGE_SIZE;
            } else {
                ranges.push((page, ::memory::PAGE_SIZE));
            }
        }
        Ok((ranges, guards))
    }

    pub fn take_native_gpu_visibility_work(
        &mut self,
        address: u64,
    ) -> Result<CpuVisibilityAdmission, Error> {
        self.ensure_replay_healthy()?;
        if self.replay_in_flight() || self.completion_pending() {
            return Ok(CpuVisibilityAdmission::Busy);
        }
        let page = address & !(::memory::PAGE_SIZE - 1);
        let access = self.reserve_cpu_access(&[(page, ::memory::PAGE_SIZE)])?;
        let dirty = self
            .renderer
            .as_ref()
            .ok_or(Error::Argument)?
            .native_page_dirty(page, ::memory::PAGE_SIZE)?;
        if !dirty && self.cpu_access_ready(&access)? {
            return Ok(CpuVisibilityAdmission::Ready);
        }
        let mut work =
            self.loan_visibility_work(Scope::CpuRanges(vec![(page, ::memory::PAGE_SIZE)]))?;
        // The fault broker performs generation-checked CONTINUE after commit.
        work.access = Some(access);
        Ok(CpuVisibilityAdmission::Work(work))
    }
}
