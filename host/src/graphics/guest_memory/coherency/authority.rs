//! Original CPU/GPU ownership, shared independently from the renderer.
//! Readers take SharedSpace before this owner. A pending write transaction
//! bridges native guard arming and publication of the actual GPU receipt.
use super::*;
use std::ops::ControlFlow;
use std::sync::{Mutex, MutexGuard};

#[derive(Clone, Default)]
pub(in crate::graphics::guest_memory) struct Authority(Arc<Mutex<State>>);

#[derive(Clone)]
pub(super) struct DirectWrite {
    pub(super) pool: Arc<Pool>,
    pub(super) receipt: WriteReceipt,
}

impl PartialEq for DirectWrite {
    fn eq(&self, other: &Self) -> bool {
        self.pool.serial == other.pool.serial && self.receipt == other.receipt
    }
}

#[derive(Default)]
pub(super) struct State {
    pub(super) guards: residency::Intervals<u64>,
    pub(super) versions: residency::Intervals<WriteReceipt>,
    pub(super) raw: residency::Intervals<Backing>,
    pub(super) direct_writes: residency::Intervals<DirectWrite>,
    direct_write_prune_tick: u32,
    pub(super) images: BTreeMap<u64, Vec<ImagePage>>,
    pending: Option<PendingWrites>,
    // A Ready gate may pin canonical holes before its input snapshot. The
    // actual writer and page generations are still unpublished.
    pub(super) preserving: residency::Intervals<()>,
}

/// The original admitted raw owners also exclude CPU reads until submission.
/// Converted images contribute only their selected CPU byte footprint.
#[derive(Default)]
pub(super) struct PendingWrites {
    pub(super) raw: residency::Intervals<Backing>,
    pub(super) converted: residency::Intervals<()>,
}

impl PendingWrites {
    pub(super) fn hole_cursor(&self) -> PendingHoles<'_> {
        PendingHoles {
            raw: self.raw.hole_cursor(),
            converted: self.converted.hole_cursor(),
        }
    }

    fn overlaps(&self, range: Range<u64>) -> bool {
        self.raw.any_overlap(range.clone()) || self.converted.any_overlap(range)
    }
}

pub(super) struct PendingHoles<'a> {
    raw: residency::HoleCursor<'a, Backing>,
    converted: residency::HoleCursor<'a, ()>,
}

impl PendingHoles<'_> {
    pub(super) fn try_visit<B>(
        &mut self,
        range: &Range<u64>,
        mut visit: impl FnMut(Range<u64>) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        self.raw
            .try_visit(range, |hole| self.converted.try_visit(&hole, &mut visit))
    }
}

impl Authority {
    pub(super) fn lock(&self) -> Result<MutexGuard<'_, State>, BootFault> {
        super::super::read_owner::lock(&self.0, "cpu_authority")
    }

    pub(in crate::graphics::guest_memory) fn canonical_operand(
        &self,
        address: u64,
        size: u64,
    ) -> bool {
        let Some(end) = address.checked_add(size) else {
            return false;
        };
        self.lock()
            .is_ok_and(|state| state.canonical_operand(address, end - address))
    }

    /// Move the exact exclusion already used by ordered input capture.
    /// Caller holds SharedSpace before any native guard can become observable.
    pub(super) fn begin_arming(
        &self,
        _memory: &memory::AddressSpace,
        pending: PendingWrites,
        scopes: &[Range<u64>],
        prearmed: &residency::Intervals<()>,
    ) -> Result<Vec<Range<u64>>, BootFault> {
        let mut state = self.lock()?;
        if state.pending.is_some() {
            return Err(fault("nested NVN CPU authority transaction"));
        }
        let mut gaps = Vec::new();
        let has_prearmed = prearmed.any();
        for scope in scopes {
            for gap in state.guards.holes(scope) {
                if has_prearmed {
                    gaps.extend(prearmed.holes(&gap));
                } else {
                    gaps.push(gap);
                }
            }
        }
        state.pending = Some(pending);
        Ok(gaps)
    }

    pub(super) fn rollback(
        &self,
        memory: &memory::AddressSpace,
        armed: &[(Range<u64>, u64)],
    ) -> Result<(), BootFault> {
        // Pending still denies the write footprint while native guards release.
        Coherence::release_unsubmitted(memory, armed)?;
        self.lock()?.pending = None;
        Ok(())
    }

    pub(in crate::graphics::guest_memory) fn clear_direct_writes(
        &self,
        range: Range<u64>,
    ) -> Result<(), BootFault> {
        let mut state = self.lock()?;
        state.direct_writes.remove(range);
        Ok(())
    }

    pub(super) fn in_flight_direct_write(
        &self,
        address: u64,
        size: u64,
    ) -> Result<Option<nvn::Submission>, BootFault> {
        if size == 0 {
            return Ok(None);
        }
        let Some(end) = address.checked_add(size) else {
            return Ok(None);
        };
        let mut state = self.lock()?;
        if !state.direct_writes.any() {
            return Ok(None);
        }
        let mut newest: Option<nvn::Submission> = None;
        let mut completed: Vec<Range<u64>> = Vec::new();
        for (span, direct) in state.direct_writes.overlaps(address..end) {
            if direct.receipt.0.completed().map_err(fault)? {
                completed.push(span);
            } else if newest
                .as_ref()
                .is_none_or(|prev| direct.receipt.0.value() > prev.value())
            {
                newest = Some(direct.receipt.0.clone());
            }
        }
        if !completed.is_empty() {
            state.direct_writes.remove_disjoint(&completed);
        }
        Ok(newest)
    }

    pub(in crate::graphics::guest_memory) fn has_in_flight_direct_write(
        &self,
        address: u64,
        size: u64,
    ) -> Result<bool, BootFault> {
        Ok(self.in_flight_direct_write(address, size)?.is_some())
    }

    pub(super) fn record_direct_writes(
        &self,
        receipt: &nvn::Submission,
        direct_writes: Vec<CpuSpan>,
    ) -> Result<(), BootFault> {
        let mut state = self.lock()?;
        state.insert_direct_writes(receipt, direct_writes);
        Ok(())
    }

    pub(super) fn commit(
        &self,
        armed: Vec<(Range<u64>, u64)>,
        guards: Vec<Range<u64>>,
        receipt: &nvn::Submission,
        images: BTreeMap<u64, Vec<ImagePage>>,
        direct_writes: Vec<CpuSpan>,
    ) -> Result<(), BootFault> {
        let mut state = self.lock()?;
        let Some(pending) = state.pending.take() else {
            return Err(fault("missing NVN CPU authority transaction"));
        };
        for (span, generation) in armed {
            state.guards.set(span, generation);
        }
        // These are the exact sorted guard scopes of one accepted submission.
        // Publish its receipt in one splice, retaining all unguarded holes.
        state
            .versions
            .set_disjoint(&guards, WriteReceipt(receipt.clone()));
        state.raw.merge_overlay(pending.raw, |_| true);
        state.insert_direct_writes(receipt, direct_writes);
        for (page, recorded) in images {
            let row = state.images.entry(page).or_default();
            for image in recorded {
                if !row.iter().any(|old| old.read.key == image.read.key) {
                    row.push(image);
                }
            }
        }
        state.preserving = residency::Intervals::default();
        Ok(())
    }
}

impl State {
    fn insert_direct_writes(
        &mut self,
        receipt: &nvn::Submission,
        mut direct_writes: Vec<CpuSpan>,
    ) {
        self.direct_write_prune_tick = self.direct_write_prune_tick.wrapping_add(1);
        if self.direct_write_prune_tick & 127 == 0 && self.direct_writes.any() {
            let mut completed = Vec::new();
            for (range, direct) in self.direct_writes.ranges() {
                if direct.receipt.0.is_known_complete() {
                    completed.push(range);
                }
            }
            if !completed.is_empty() {
                self.direct_writes.remove_disjoint(&completed);
            }
        }
        if direct_writes.is_empty() {
            return;
        }
        direct_writes.sort_unstable_by_key(|w| (w.pool.serial, w.range.start));
        let write_receipt = WriteReceipt(receipt.clone());
        let mut i = 0;
        let mut ranges: Vec<Range<u64>> = Vec::new();
        while i < direct_writes.len() {
            let serial = direct_writes[i].pool.serial;
            let pool = direct_writes[i].pool.clone();
            ranges.clear();
            while i < direct_writes.len() && direct_writes[i].pool.serial == serial {
                let r = direct_writes[i].range.clone();
                if !r.is_empty() {
                    if let Some(last) = ranges.last_mut()
                        && r.start <= last.end
                    {
                        last.end = last.end.max(r.end);
                    } else {
                        ranges.push(r);
                    }
                }
                i += 1;
            }
            if !ranges.is_empty() {
                self.direct_writes.set_disjoint(
                    &ranges,
                    DirectWrite {
                        pool,
                        receipt: write_receipt.clone(),
                    },
                );
            }
        }
    }

    /// The broker can nominate neighbours. Only the same current guard and
    /// original writer may widen an observation beyond its faulting page.
    pub(super) fn native_fault_scope(
        &self,
        page: memory::CpuGuardFault,
    ) -> Result<Range<u64>, BootFault> {
        let address = page.address;
        let first = add(address, PAGE_SIZE)?;
        let limit = add(address, page.max_bytes)?;
        let Some((span, generation)) = self.guards.overlaps(address..limit).next() else {
            return Ok(address..first);
        };
        if span.start != address || *generation != page.generation {
            return Ok(address..first);
        }
        let Some((written, _)) = self.versions.overlaps(address..span.end).next() else {
            return Ok(address..first);
        };
        if written.start != address {
            return Ok(address..first);
        }
        let window = memory::CpuGuardFault::OBSERVATION_WINDOW_BYTES;
        let mut end = written.end;
        if end - address > window {
            // Widen a stream only for one contiguous staged raw source.
            let raw_end = self
                .raw
                .overlaps(address..end)
                .next()
                .filter(|(raw, owner)| {
                    raw.start == address
                        && owner.0.has_mapped_raw()
                        && !owner.0.direct_publication(false)
                })
                .map_or(address, |(raw, _)| raw.end / PAGE_SIZE * PAGE_SIZE);
            let image_start = self
                .images
                .range(address..end)
                .find(|(_, entries)| !entries.is_empty())
                .map_or(end, |(&page, _)| page);
            end = raw_end.min(image_start).max(address + window);
        }
        Ok(address..end)
    }

    pub(super) fn pending_publication_overlap(&self, page: Range<u64>) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|pending| pending.overlaps(page.clone()))
            || self.preserving.overlaps(page).next().is_some()
    }

    // The native guard is page-wide; SDK values can be strictly smaller.
    pub(super) fn canonical_operand(&self, address: u64, size: u64) -> bool {
        let page = address & !(PAGE_SIZE - 1);
        let Some(end) = address.checked_add(size) else {
            return false;
        };
        if size == 0 || end - page > PAGE_SIZE {
            return false;
        }
        self.guards.at(page).is_some()
            && !self.unpublished_operand(address..end)
            && self.raw.overlaps(address..end).next().is_none()
            && !self.image_operand(page, address..end)
    }

    pub(super) fn unpublished_operand(&self, range: Range<u64>) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|pending| pending.overlaps(range.clone()))
            || self.preserving.overlaps(range).next().is_some()
    }

    pub(super) fn image_operand(&self, page: u64, range: Range<u64>) -> bool {
        self.images.get(&page).is_some_and(|row| {
            row.iter().any(|image| {
                image
                    .parts
                    .iter()
                    .any(|part| part.cpu.start < range.end && range.start < part.cpu.end)
            })
        })
    }
}
