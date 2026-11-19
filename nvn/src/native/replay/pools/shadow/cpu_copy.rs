//! Exact CPU copies preserve disjoint retained GPU owners on the same page.
use super::*;
use ::memory::{AddressSpace, CpuWriteObservation, GuestAddr};

impl Shadow {
    /// The caller holds source and destination-page canonical leases. No new
    /// writer may enter these bytes, even from the reservation's older epoch.
    pub(in crate::native::replay::pools) fn try_shared_cpu_copy(
        shadows: &[Arc<Self>],
        memory: &Arc<Mutex<AddressSpace>>,
        dst: u64,
        src: u64,
        size: usize,
        pending_epoch: bool,
    ) -> Result<Result<bool, ::memory::Error>, Error> {
        let len = u64::try_from(size).map_err(|_| Error::Argument)?;
        let source = src..src.checked_add(len).ok_or(Error::Argument)?;
        let destination = dst..dst.checked_add(len).ok_or(Error::Argument)?;
        let mask = ::memory::PAGE_SIZE - 1;
        let destination_pages =
            (dst & !mask)..(destination.end.checked_add(mask).ok_or(Error::Argument)? & !mask);
        let mut states = Vec::with_capacity(shadows.len());
        for shadow in shadows {
            shadow.ensure_healthy()?;
            let BackingLease::Guest { memory: owner, .. } = &shadow.backing else {
                return Ok(Ok(false));
            };
            if !Arc::ptr_eq(owner, memory) {
                return Err(Error::Argument);
            }
            let state = shadow.state.lock().map_err(|_| Error::Argument)?;
            if state.faulted {
                return Err(Error::Renderer(vk::Error::Device));
            }
            states.push(state);
        }
        let mut renew = Vec::new();
        for (index, (shadow, state)) in shadows.iter().zip(&mut states).enumerate() {
            // Completed writer epochs can still own dirty native bytes. Test
            // actual source and overwritten destination, not their neighbors.
            for range in [&source, &destination] {
                if let Some(range) = shadow.cpu_copy_range(range)? {
                    let State {
                        writers,
                        writer_index,
                        ..
                    } = &mut **state;
                    if writer_index.overlapping(writers, range).next().is_some() {
                        observe(false, 0, pending_epoch);
                        return Ok(Ok(false));
                    }
                }
            }
            let Some(range) = shadow.cpu_copy_range(&destination_pages)? else {
                continue;
            };
            let first = shadow.page_start(range.start);
            for (&page, baseline) in state.pages.range(first..range.end) {
                if let Some(proof) = &baseline.ownership_proof {
                    renew.push((index, page, baseline.canonical.len(), proof.clone()));
                }
            }
        }
        let mut memory = memory.lock().map_err(|_| Error::Argument)?;
        let Some(guard) = memory.cpu_guard().filter(|guard| guard.is_active()) else {
            return Ok(Ok(false));
        };
        let mut before = CpuWriteObservation::default();
        for &(owner, page, len, ref proof) in &renew {
            let address = shadows[owner].cpu_copy_address(page)?;
            let end = address.checked_add(len as u64).ok_or(Error::Argument)?;
            let mut guarded = address;
            while guarded < end {
                let Some((_, limit, _)) = guard.generation_run(guarded) else {
                    observe(false, 0, pending_epoch);
                    return Ok(Ok(false));
                };
                if limit <= guarded {
                    return Err(Error::Argument);
                }
                guarded = limit;
            }
            // Native stores are excluded by this guarded page. An original
            // stale/ABA proof cannot become valid merely because this copy
            // writes a different byte. Leave such a page to ordinary visibility.
            if !memory
                .cpu_write_unchanged_observed(proof, &mut before)
                .map_err(|_| Error::Argument)?
            {
                observe(false, 0, pending_epoch);
                return Ok(Ok(false));
            }
        }
        match memory.try_shared_cpu_copy(GuestAddr::new(dst), GuestAddr::new(src), size) {
            Ok(true) => {}
            other => return Ok(other),
        }
        // The controlled copy preserved historical COW inputs and advanced CPU
        // epochs. All affected Shadows and AddressSpace remain locked. Only
        // these prevalidated disjoint owner proofs may acknowledge that store.
        let refreshed = (|| {
            let mut after = CpuWriteObservation::default();
            renew
                .iter()
                .map(|&(owner, page, len, _)| {
                    let address = shadows[owner].cpu_copy_address(page)?;
                    let proof = memory
                        .cpu_write_stamp_observed(GuestAddr::new(address), len as u64, &mut after)
                        .map_err(|_| Error::Argument)?
                        .ok_or(Error::Argument)?;
                    Ok((owner, page, proof))
                })
                .collect::<Result<Vec<_>, Error>>()
        })();
        let refreshed = match refreshed {
            Ok(refreshed) => refreshed,
            Err(error) => {
                // The CPU copy already happened. Never retry it through a
                // different route or let a worker consume partial renewals.
                for (shadow, state) in shadows.iter().zip(&mut states) {
                    state.faulted = true;
                    shadow
                        .faulted
                        .store(true, std::sync::atomic::Ordering::Release);
                }
                return Err(error);
            }
        };
        let pages = refreshed.len();
        for (owner, page, proof) in refreshed {
            states[owner]
                .pages
                .get_mut(&page)
                .expect("prevalidated baseline retained under its Shadow lock")
                .ownership_proof = Some(proof);
        }
        observe(true, pages, pending_epoch);
        Ok(Ok(true))
    }

    fn cpu_copy_address(&self, offset: usize) -> Result<u64, Error> {
        self.span
            .cpu_address
            .and_then(|base| base.checked_add(offset as u64))
            .ok_or(Error::Argument)
    }

    fn cpu_copy_range(&self, cpu: &Range<u64>) -> Result<Option<Range<usize>>, Error> {
        let base = self.span.cpu_address.ok_or(Error::Argument)?;
        let end = base.checked_add(self.span.size).ok_or(Error::Argument)?;
        let lo = cpu.start.max(base);
        let hi = cpu.end.min(end);
        Ok((lo < hi).then(|| (lo - base) as usize..(hi - base) as usize))
    }
}

fn observe(copied: bool, pages: usize, pending_epoch: bool) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static COPIES: AtomicU64 = AtomicU64::new(0);
    static PAGES: AtomicU64 = AtomicU64::new(0);
    static PENDING: AtomicU64 = AtomicU64::new(0);
    static REJECTED: AtomicU64 = AtomicU64::new(0);
    if !copied {
        REJECTED.fetch_add(1, Relaxed);
        return;
    }
    PAGES.fetch_add(pages as u64, Relaxed);
    PENDING.fetch_add(u64::from(pending_epoch), Relaxed);
    let copies = COPIES.fetch_add(1, Relaxed) + 1;
    if copies.is_power_of_two() {
        eprintln!(
            "nvn: exact canonical CPU copies={copies} preserved_neighbor_pages={} source_page_epoch_bypasses={} owner_or_proof_rejections={}; actual source/destination checked, original disjoint owner proofs renewed under the copy lock, guest PTEs remain guarded",
            PAGES.load(Relaxed),
            PENDING.load(Relaxed),
            REJECTED.load(Relaxed),
        );
    }
}
