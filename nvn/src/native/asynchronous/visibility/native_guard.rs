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
        let page = address & !(::memory::PAGE_SIZE - 1);
        // Reserve before renderer/backlog admission, once per fault. Replacing
        // this token on retries could keep capturing newer producers forever.
        let access = match self.asynchronous.native_cpu_accesses.remove(&page) {
            Some(access) => access,
            None => self.reserve_cpu_access(&[(page, ::memory::PAGE_SIZE)])?,
        };
        // The broker, not the renderer, owns this fault's PTE. A published
        // buffer-only ticket has no image pins or PTEs left to retire. Keep
        // the original reservation for the live ownership checks below.
        let followups = &mut self.asynchronous.cpu_visibility_followup;
        if followups
            .get(&access.id())
            .is_some_and(|f| f.published && f.textures.is_empty() && f.guards.is_empty())
        {
            followups.remove(&access.id());
            self.asynchronous.reclamation_generation =
                self.asynchronous.reclamation_generation.wrapping_add(1);
        }
        // The reservation excludes later overlapping producers. A page whose
        // original writers have published needs no renderer loan just to prove
        // it is clean while unrelated commands continue recording.
        if !self
            .asynchronous
            .cpu_visibility_followup
            .contains_key(&access.id())
            && self.cpu_access_ready(&access)?
            && !self.cpu_access_has_resident_textures(&access)?
        {
            if !self.cpu_access_has_buffer_owners(&access)? {
                if self.request_cpu_visibility(&access)?.is_some() {
                    self.clear_cpu_visibility_request(&access)?;
                    return Ok(CpuVisibilityAdmission::Ready);
                }
            } else if !self.replay_in_flight() && self.renderer.is_some() {
                self.group_native_buffer_fault(&access, page)?;
            }
        }
        match self.take_cpu_visibility_work(&access)? {
            CpuVisibilityAdmission::Busy => {
                self.asynchronous.native_cpu_accesses.insert(page, access);
                Ok(CpuVisibilityAdmission::Busy)
            }
            CpuVisibilityAdmission::Ready => Ok(CpuVisibilityAdmission::Ready),
            CpuVisibilityAdmission::Work(mut work) => {
                // The broker compares its original generation before CONTINUE.
                // Never release a newly armed generation from the NVN side.
                work.guards.clear();
                work.access = Some(access);
                Ok(CpuVisibilityAdmission::Work(work))
            }
        }
    }

    pub(super) fn retain_native_visibility_access(
        &mut self,
        work: &mut VisibilityWork,
    ) -> Result<(), Error> {
        if let Some(access) = work.access.take() {
            let ranges = self.cpu_access_ranges(&access)?;
            let [(page, size)] = ranges.as_slice() else {
                return Err(Error::Argument);
            };
            if !(::memory::PAGE_SIZE..=writers::FAULT_WINDOW).contains(size)
                || !size.is_multiple_of(::memory::PAGE_SIZE)
                || self.asynchronous.native_cpu_accesses.contains_key(page)
            {
                return Err(Error::Argument);
            }
            // The broker retries after Work; its original reservation must
            // survive both completion and the later renderer retirement loan.
            self.asynchronous.native_cpu_accesses.insert(*page, access);
        }
        Ok(())
    }
}
