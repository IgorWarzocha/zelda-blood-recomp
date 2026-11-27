//! Native faults whose exact mapped bytes already have live host releases.
//! Exact releases and fault verdicts govern readiness, never retirement.
use super::{super::authority::Authority, *};
use residency::HostReleases;

#[derive(Clone)]
pub(in crate::graphics) struct NativeRawPublication {
    authority: Authority,
    releases: HostReleases,
    demand: fault_release::Demand,
}

pub(in crate::graphics) struct NativeRawPage {
    fault: memory::CpuGuardFault,
    writer: WriteReceipt,
    patches: Vec<DirectPatch>,
    waited: bool,
}

impl Resources {
    pub(in crate::graphics) fn native_raw_publication(&self) -> NativeRawPublication {
        NativeRawPublication {
            authority: self.coherence.authority.clone(),
            releases: self.aliases.host_visible.clone(),
            demand: self.coherence.fault_releases.clone(),
        }
    }
}

impl NativeRawPublication {
    pub(in crate::graphics) fn commit_ready_raw(
        &self,
        space: &SharedSpace,
        work: ReadyRaw,
        traced: bool,
    ) -> Result<(bool, usize, Option<(u64, u64)>), BootFault> {
        // Carry original guards, writers and direct release identities into
        // canonical commit. An issue in progress leaves pending authority.
        let ready = work.work.finish_ready()?;
        let ready_ns = traced.then(platform::frame_trace::now_ns);
        let mut memory = locked_space(space)?;
        let space_ns = traced.then(platform::frame_trace::now_ns);
        let (committed, pages) =
            self.authority
                .commit_ready::<true>(&self.releases, &mut memory, ready)?;
        Ok((committed, pages, ready_ns.zip(space_ns)))
    }

    pub(in crate::graphics) fn begin(
        &self,
        fault_page: memory::CpuGuardFault,
        allow_write: bool,
    ) -> Result<Option<NativeRawPage>, BootFault> {
        let result = self.try_begin(fault_page, allow_write)?;
        if result.is_none() && !fault_page.write && fault_page.max_bytes == PAGE_SIZE {
            self.authority.probe_fault(fault_page);
        }
        Ok(result)
    }

    fn try_begin(
        &self,
        fault_page: memory::CpuGuardFault,
        allow_write: bool,
    ) -> Result<Option<NativeRawPage>, BootFault> {
        if (fault_page.write && !allow_write) || fault_page.max_bytes != PAGE_SIZE {
            return Ok(None);
        }
        let address = fault_page.address;
        let page = address..add(address, PAGE_SIZE)?;
        let state = self.authority.lock()?;
        if state.guards.at(address) != Some(&fault_page.generation)
            || state.pending_publication_overlap(page.clone())
            || state
                .images
                .get(&address)
                .is_some_and(|row| !row.is_empty())
        {
            return Ok(None);
        }
        let writer = state
            .versions
            .at(address)
            .ok_or_else(|| fault("missing native raw CPU page receipt"))?;
        let releases = self.releases.lock();
        let mut patches = Vec::new();
        for (range, owner) in state.raw.overlaps(page) {
            if !owner.0.is_live() || !owner.0.direct_publication(true) {
                return Ok(None);
            }
            let span = owner.0.cpu_slice(range.start, range.end - range.start)?;
            let start = span.address();
            let end = add(start, span.size())?;
            let mut cursor = start;
            for (part, release) in releases.ranges.overlaps(start..end) {
                if cursor != part.start || !release.receipt().same_timeline(&writer.0) {
                    return Ok(None);
                }
                let offset = part.start - start;
                DirectPatch::append(
                    &mut patches,
                    (range.start - address + offset) as usize,
                    span.slice(offset, part.end - part.start).map_err(fault)?,
                    release,
                    Some(&writer.0),
                )?;
                cursor = part.end;
            }
            if cursor != end {
                return Ok(None);
            }
        }
        if patches.is_empty() {
            return Ok(None);
        }
        let ready = NativeRawPage {
            fault: fault_page,
            writer: writer.clone(),
            patches,
            waited: false,
        };
        drop(releases);
        drop(state);
        if platform::frame_trace::event_enabled("nvn_fault_release_loan") {
            let required = ready
                .receipts()
                .map(|receipt| receipt.value())
                .max()
                .unwrap();
            platform::frame_trace::event(
                "nvn_fault_release_loan",
                format_args!(
                    "page={address} generation={} fault_tid={} batch={} required={required} ranges={} detached=true",
                    fault_page.generation,
                    fault_page.tid,
                    ready.writer.0.value(),
                    ready.patches.len(),
                ),
            );
        }
        ready.trace_points("nvn_native_point_loan")?;
        Ok(Some(ready))
    }

    pub(in crate::graphics) fn pending_receipt(
        &self,
        page: &mut NativeRawPage,
    ) -> Result<Option<nvn::HostObservation>, BootFault> {
        let pending = super::readiness::first_pending(page.receipts())?;
        if pending.is_some() && !std::mem::replace(&mut page.waited, true) {
            // Learn only from the real block. A replaced or retired pool
            // cannot recreate demand from a delayed raw publication.
            let address = page.fault.address;
            let scope = address..add(address, PAGE_SIZE)?;
            let state = self.authority.lock()?;
            if state.guards.at(address) == Some(&page.fault.generation)
                && state.versions.at(address) == Some(&page.writer)
                && !state.pending_publication_overlap(scope.clone())
            {
                let ranges = state
                    .raw
                    .overlaps(scope)
                    .filter(|(_, owner)| owner.0.is_live())
                    .map(|(range, owner)| (owner.0.serial, range))
                    .collect::<Vec<_>>();
                for wait in self.demand.remember(address, &ranges, !page.fault.write) {
                    wait.record();
                }
            }
        }
        Ok(pending)
    }

    pub(in crate::graphics) fn commit(
        &self,
        memory: &mut memory::AddressSpace,
        ready: NativeRawPage,
    ) -> Result<bool, BootFault> {
        let address = ready.fault.address;
        let generation = ready.fault.generation;
        let page = address..add(address, PAGE_SIZE)?;
        let mut state = self.authority.lock()?;
        let Some(&current) = state.guards.at(address) else {
            return Ok(true);
        };
        if current != generation
            || state.versions.at(address) != Some(&ready.writer)
            || state.pending_publication_overlap(page.clone())
        {
            return Ok(false);
        }
        let mut releases = self.releases.lock();
        if ready.patches.iter().any(|patch| {
            let expected = patch.range();
            !releases
                .ranges
                .overlaps(expected.clone())
                .next()
                .is_some_and(|(part, current)| part == expected && current == &patch.release)
        }) {
            return Ok(false);
        }
        let guard = memory
            .cpu_guard()
            .ok_or_else(|| fault("missing armed native raw CPU guard"))?;
        publish_direct(memory, address, &ready.patches)?;
        for patch in &ready.patches {
            releases.ranges.remove(patch.range());
        }
        let lineage = releases.lineage.clone();
        drop(releases);
        if !guard
            .release(address, PAGE_SIZE, generation)
            .map_err(fault)?
        {
            return Err(fault((
                "native raw CPU guard changed before publication",
                address,
            )));
        }
        state.forget_published(page.clone());
        ready.trace_points("nvn_native_point_publish")?;
        if let Some(trace) = lineage {
            trace.cpu_publish(&page);
        }
        if platform::frame_trace::event_enabled("nvn_cpu_direct_raw") {
            platform::frame_trace::event(
                "nvn_cpu_direct_raw",
                format_args!(
                    "page={address} generation={generation} fault_tid={} fragments={} bytes={} newest_producer={} detached=true",
                    ready.fault.tid,
                    ready.patches.len(),
                    ready
                        .patches
                        .iter()
                        .map(|patch| patch.span.size())
                        .sum::<u64>(),
                    ready.writer.0.value(),
                ),
            );
        }
        Ok(true)
    }
}

impl NativeRawPage {
    fn receipts(&self) -> impl Iterator<Item = nvn::HostObservation> + '_ {
        super::readiness::direct_observations(&self.patches, &self.writer.0)
    }

    pub(in crate::graphics) fn finish_ready(&self) -> Result<(), BootFault> {
        if super::readiness::first_pending(self.receipts())?.is_some() {
            return Err(fault("accepted raw observation became incomplete"));
        }
        Ok(())
    }

    fn trace_points(&self, event: &'static str) -> Result<(), BootFault> {
        if !platform::frame_trace::event_enabled(event) {
            return Ok(());
        }
        for patch in &self.patches {
            let Some(point) = &patch.point else { continue };
            let physical_complete = if event == "nvn_native_point_publish" {
                Some(point.physical_completed().map_err(fault)?)
            } else {
                None
            };
            platform::frame_trace::event(
                event,
                format_args!(
                    "page={} generation={} fault_tid={} batch={} after_program={} after_command={} report_bytes={} publication_start={} bytes={} physical={} physical_complete={physical_complete:?} detached=true",
                    self.fault.address,
                    self.fault.generation,
                    self.fault.tid,
                    point.value(),
                    point.producer_position().unwrap(),
                    point.producer_command().unwrap(),
                    point.report_bytes(),
                    self.fault.address + patch.at as u64,
                    patch.span.size(),
                    patch.span.address(),
                ),
            );
        }
        Ok(())
    }
}
