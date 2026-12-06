//! Read a GPU-owned SDK operand without admitting its page to the guest CPU.
use super::*;

pub(in crate::graphics) enum Sample<const N: usize> {
    Value([u8; N]),
    Wait(nvn::HostObservation),
    Device(nvn::PhysicalSlice),
    Unavailable,
}

pub(in crate::graphics::guest_memory) enum PreviewWord {
    Cpu(u64),
    Released(u64),
    Device(u64),
}

/// One already-held SharedSpace loan and one raw authority view cover the
/// original operand pair. Preview never publishes, polls or learns demand.
pub(in crate::graphics::guest_memory) struct PredicatePreview<'a> {
    resources: &'a Resources,
    memory: &'a memory::AddressSpace,
    state: std::sync::MutexGuard<'a, State>,
    receipt_done: std::cell::RefCell<smallvec::SmallVec<[(usize, bool); 8]>>,
    /// Per-page cache: `(page_va, readable, state_guarded, cpu_guard_overlaps_page)`
    /// avoids redundant AddressSpace::readable + CpuGuard::overlaps lookups for
    /// packed occlusion query pairs sharing the same 4 KiB page.
    page_cache: std::cell::Cell<(u64, bool, bool, bool)>,
}

impl PredicatePreview<'_> {
    #[inline]
    fn receipt_completed(&self, receipt: &WriteReceipt) -> Result<bool, BootFault> {
        let key = receipt as *const WriteReceipt as usize;
        {
            let cache = self.receipt_done.borrow();
            if let Some(&(_, done)) = cache.iter().find(|&&(k, _)| k == key) {
                return Ok(done);
            }
        }
        let done = receipt.0.completed().map_err(fault)?;
        self.receipt_done.borrow_mut().push((key, done));
        Ok(done)
    }

    pub(in crate::graphics::guest_memory) fn word(
        &self,
        at: u64,
    ) -> Result<Option<PreviewWord>, BootFault> {
        let page = at & !(PAGE_SIZE - 1);
        let Some(end) = at.checked_add(8) else {
            return Ok(None);
        };
        let va = GuestAddr::new(at);
        let same_page = end - page <= PAGE_SIZE;
        let (readable, guarded, page_cpu_guarded) = if same_page {
            let cached = self.page_cache.get();
            if cached.0 == page {
                (cached.1, cached.2, cached.3)
            } else {
                let r = self.memory.readable(GuestAddr::new(page), PAGE_SIZE);
                let g = self.state.guards.at(page).is_some();
                let cg = self
                    .memory
                    .cpu_guard()
                    .is_some_and(|guard| guard.overlaps(page, PAGE_SIZE));
                self.page_cache.set((page, r, g, cg));
                (r, g, cg)
            }
        } else {
            (
                self.memory.readable(va, 8),
                false,
                self.memory
                    .cpu_guard()
                    .is_some_and(|guard| guard.overlaps(at, 8)),
            )
        };
        if !readable {
            return Ok(None);
        }
        let bytes = at..end;
        let image = guarded && self.state.image_operand(page, bytes.clone());
        let raw = (guarded && !image)
            .then(|| self.state.raw.overlaps(bytes.clone()).next())
            .flatten();
        let canonical =
            guarded && !image && raw.is_none() && !self.state.unpublished_operand(bytes.clone());
        let mut value = [0; 8];
        if canonical {
            self.memory.canonical_read(va, &mut value)
        } else if page_cpu_guarded
            && (!same_page
                || self
                    .memory
                    .cpu_guard()
                    .is_some_and(|guard| guard.overlaps(at, 8)))
        {
            let Some((range, owner)) = raw else {
                return Ok(None);
            };
            if range != bytes {
                return Ok(None);
            }
            let slice = owner.0.cpu_slice(at, 8)?;
            let address = slice.address();
            if slice.has_raw_host_mapping()
                && let Some(release) = self
                    .resources
                    .aliases
                    .host_observation(address..address + 8)
                && let Some(value) = release.observed(address)?
            {
                return Ok(Some(PreviewWord::Released(u64::from_le_bytes(value))));
            }
            return Ok(Some(PreviewWord::Device(address)));
        } else {
            // Direct-coherent raw GPU writes are not UFFD-guarded. Check whether
            // an in-flight accepted GPU raw write still shadows this predicate word.
            for (receipt, pool) in self.state.direct_writes.overlaps(bytes.clone()) {
                if !self.receipt_completed(receipt)? {
                    if let Some(phys) = pool.cpu_physical_range(&bytes) {
                        return Ok(Some(PreviewWord::Device(phys.start)));
                    }
                    let slice = pool.cpu_slice(at, 8)?;
                    return Ok(Some(PreviewWord::Device(slice.address())));
                }
            }
            // Direct-coherent pools have no UFFD write guard blocking guest CPU
            // overwrites/resets, so always return PreviewWord::Cpu rather than
            // Released (which caches the word across commands sharing a tail).
            self.memory.read(va, &mut value)
        }
        .map_err(mem)?;
        Ok(Some(PreviewWord::Cpu(u64::from_le_bytes(value))))
    }
}

impl Resources {
    /// Learn only a real CPU consumer's exact guarded bytes. Demand has no
    /// authority and does not retain the pool after its retirement.
    pub(in crate::graphics) fn remember_sdk_read(
        &self,
        at: u64,
        size: u64,
        blocked: bool,
    ) -> Result<(), BootFault> {
        let Some(end) = at.checked_add(size) else {
            return Ok(());
        };
        let page = at & !(PAGE_SIZE - 1);
        if size == 0 || end - page > PAGE_SIZE {
            return Ok(());
        }
        let state = self.coherence.authority.lock()?;
        if state.guards.at(page).is_none() || state.image_operand(page, at..end) {
            return Ok(());
        }
        let Some((range, owner)) = state.raw.overlaps(at..end).next() else {
            return Ok(());
        };
        if range != (at..end) || !owner.0.direct_publication(true) {
            return Ok(());
        }
        let serial = owner.0.serial;
        drop(state);
        for wait in self
            .coherence
            .fault_releases
            .remember(page, &[(serial, at..end)], blocked)
        {
            wait.record();
        }
        Ok(())
    }

    pub(in crate::graphics) fn sample_raw<const N: usize>(
        &self,
        mem: &memory::AddressSpace,
        at: u64,
    ) -> Result<Sample<N>, BootFault> {
        self.sample_raw_observed(mem, at).map(|(sample, _)| sample)
    }

    pub(in crate::graphics::guest_memory) fn predicate_preview<'a>(
        &'a self,
        memory: &'a memory::AddressSpace,
    ) -> Result<PredicatePreview<'a>, BootFault> {
        Ok(PredicatePreview {
            resources: self,
            memory,
            state: self.coherence.authority.lock()?,
            receipt_done: std::cell::RefCell::new(smallvec::SmallVec::new()),
            page_cache: std::cell::Cell::new((u64::MAX, false, false, false)),
        })
    }

    pub(in crate::graphics::guest_memory) fn sample_raw_observed<const N: usize>(
        &self,
        mem: &memory::AddressSpace,
        at: u64,
    ) -> Result<(Sample<N>, bool), BootFault> {
        let state = self.coherence.authority.lock()?;
        let Some(slice) = state.raw_operand::<N>(mem, at)? else {
            if let Some(end) = at.checked_add(N as u64)
                && N != 0
                && mem.readable(GuestAddr::new(at), N as u64)
            {
                let mut had_direct = false;
                let mut direct_pool = None;
                for (receipt, pool) in state.direct_writes.overlaps(at..end) {
                    had_direct = true;
                    if !receipt.0.completed().map_err(fault)? {
                        return Ok((Sample::Wait(receipt.0.clone().into()), false));
                    }
                    if direct_pool.is_none() {
                        direct_pool = Some(pool.clone());
                    }
                }
                if had_direct
                    && let Some(pool) = direct_pool
                    && let Some(view) = pool.canonical_view()
                    && let Some(base) = pool.source
                    && let Some(offset) = at.checked_sub(base)
                {
                    let mut value = [0u8; N];
                    if view.read_bytes(offset, &mut value) {
                        return Ok((Sample::Value(value), true));
                    }
                }
            }
            return Ok((Sample::Unavailable, false));
        };
        if !slice.has_raw_host_mapping() {
            return Ok((Sample::Device(slice), false));
        }
        let start = slice.address();
        let end = start + slice.size();
        let single = self.aliases.host_observation(start..end);
        if let Some(release) = &single
            && let Some(value) = release.observed(start)?
        {
            return Ok((Sample::Value(value), true));
        }
        // Exact scalar bytes can cross release intervals (or two points in
        // one broad release). Do not widen their wait to a common batch tail.
        let mut cursor = start;
        let mut pending = None;
        for (part, release) in self.aliases.host_observation_parts(start..end) {
            if part.start != cursor {
                break;
            }
            let retained = slice
                .slice(part.start - start, part.end - part.start)
                .map_err(fault)?;
            let receipt = release.receipt();
            if let Some(point) = receipt.host_observation(&retained) {
                if pending.is_none() && !point.completed().map_err(fault)? {
                    pending = Some(point);
                }
            } else {
                let mut lo = 0;
                for hi in receipt
                    .host_observation_boundaries(&retained)
                    .into_iter()
                    .chain(std::iter::once(retained.size()))
                {
                    let fragment = retained.slice(lo, hi - lo).map_err(fault)?;
                    let observation = receipt
                        .host_observation(&fragment)
                        .unwrap_or_else(|| receipt.clone().into());
                    if pending.is_none() && !observation.completed().map_err(fault)? {
                        pending = Some(observation);
                    }
                    lo = hi;
                }
            }
            cursor = part.end;
        }
        if cursor != end {
            return Ok((Sample::Device(slice), false));
        }
        if let Some(observation) = pending {
            drop(state);
            self.remember_sdk_read(at, N as u64, true)?;
            return Ok((Sample::Wait(observation), false));
        }
        let mut value = [0; N];
        // The device lock excludes admission between checking the exact raw
        // release and copying. Native CPU stores cannot pass the live guard.
        unsafe { slice.copy_host_raw(&mut value) }.map_err(fault)?;
        if let Some(release) = single {
            release.remember(slice.address(), &value)?;
        }
        drop(state);
        self.remember_sdk_read(at, N as u64, false)?;
        Ok((Sample::Value(value), false))
    }
}

impl authority::State {
    /// Both preview and CPU observation qualify the same guarded physical bytes.
    /// Their caller keeps this authority loan for the observation it performs.
    fn raw_operand<const N: usize>(
        &self,
        mem: &memory::AddressSpace,
        at: u64,
    ) -> Result<Option<nvn::PhysicalSlice>, BootFault> {
        let Some(end) = at.checked_add(N as u64) else {
            return Ok(None);
        };
        let page = at & !(PAGE_SIZE - 1);
        if N == 0
            || end - page > PAGE_SIZE
            || self.guards.at(page).is_none()
            || !mem.readable(GuestAddr::new(at), N as u64)
            || self.image_operand(page, at..end)
        {
            return Ok(None);
        }
        let Some((range, owner)) = self.raw.overlaps(at..end).next() else {
            return Ok(None);
        };
        if range != (at..end) {
            return Ok(None);
        }
        owner.0.cpu_slice(at, N as u64).map(Some)
    }
}
