//! Native faults whose exact mapped bytes already have live host releases.
//! Exact releases and fault verdicts govern readiness, never retirement.
use super::{
    super::{authority::Authority, fault_cut::FaultCuts},
    *,
};
use residency::HostReleases;

#[derive(Clone)]
pub(in crate::graphics) struct NativeRawPublication {
    authority: Authority,
    releases: HostReleases,
    demand: fault_release::Demand,
    cuts: FaultCuts,
}

pub(in crate::graphics) struct NativeRawPage {
    fault: memory::CpuGuardFault,
    writer: WriteReceipt,
    patches: Vec<DirectPatch>,
    demand: Demand,
}

enum Demand {
    Live,
    Admitted(Vec<fault_release::BlockedRead>),
    Recorded,
}

impl PagePublication {
    /// Keep the exact direct patches and demand admitted by the SDK. Image,
    /// staged, wider and changed-generation observations keep their owner.
    pub(in crate::graphics) fn into_native_raw(
        self,
        fault: memory::CpuGuardFault,
    ) -> Result<NativeRawPage, Self> {
        let exact_scope = matches!(self.scope.as_slice(), [scope]
            if scope.start == fault.address && scope.end - scope.start == PAGE_SIZE);
        let exact_direct = matches!(self.pages.as_slice(), [page] if
            page.address == fault.address && page.generation == fault.generation
            && page.patches.is_empty() && !page.direct.is_empty());
        if !exact_scope || !exact_direct || self.readback.is_some() || !self.codecs.is_empty() {
            return Err(self);
        }
        let page = self.pages.into_iter().next().unwrap();
        Ok(NativeRawPage {
            fault,
            writer: page.submission,
            patches: page.direct,
            demand: Demand::Admitted(self.blocked_read),
        })
    }
}

impl Resources {
    pub(in crate::graphics) fn native_raw_publication(&self) -> NativeRawPublication {
        NativeRawPublication {
            authority: self.coherence.authority.clone(),
            releases: self.aliases.host_visible.clone(),
            demand: self.coherence.fault_releases.clone(),
            cuts: self.coherence.fault_cuts.clone(),
        }
    }

    pub(in crate::graphics::guest_memory::coherency) fn lend_native_fault_cut(
        &self,
        device: &nvn::Device,
        batch: u64,
        fault_page: memory::CpuGuardFault,
    ) -> Result<Option<NativeRawPage>, BootFault> {
        let address = fault_page.address;
        let page = address..add(address, PAGE_SIZE)?;
        let state = self.coherence.authority.lock()?;
        let Some(writer) = raw_writer(&state, fault_page, &page)? else {
            return Ok(None);
        };
        let mut spans = Vec::new();
        let mut offsets = Vec::new();
        for (range, owner) in state.raw.overlaps(page) {
            if !owner.0.is_live() || !owner.0.direct_publication(true) {
                return Ok(None);
            }
            spans.push(owner.0.cpu_slice(range.start, range.end - range.start)?);
            offsets.push((range.start - address) as usize);
        }
        if !self.aliases.observes_only_raw(&spans) {
            return Ok(None);
        }
        let Some(cut) = device.lend_observed_host_raw(&writer.0, &spans) else {
            return Ok(None);
        };
        let mut releases = self.aliases.host_visible.lock();
        // Leave earlier exact releases and producer points intact. Only grant
        // the valid current raw fragments with no retained release.
        let granted = releases.fill_raw_release_gaps(&spans, &cut);
        let mut patches = Vec::new();
        for (at, span) in offsets.into_iter().zip(&spans) {
            if !append_loan(&releases.ranges, writer, at, span, &mut patches)? {
                return Ok(None);
            }
        }
        let ready = NativeRawPage {
            fault: fault_page,
            writer: writer.clone(),
            patches,
            demand: Demand::Live,
        };
        drop(releases);
        drop(state);
        if platform::frame_trace::event_enabled("nvn_fault_cut_release") {
            platform::frame_trace::event(
                "nvn_fault_cut_release",
                format_args!(
                    "page={address} generation={} fault_tid={} batch={batch} writer={} release={} granted={granted} fragments={} bytes={}",
                    fault_page.generation,
                    fault_page.tid,
                    ready.writer.0.value(),
                    cut.value(),
                    spans.len(),
                    spans.iter().map(nvn::PhysicalSlice::size).sum::<u64>(),
                ),
            );
        }
        Ok(Some(ready))
    }
}

impl NativeRawPublication {
    pub(in crate::graphics) fn can_wait_for_fault_cut(fault: memory::CpuGuardFault) -> bool {
        FaultCuts::eligible(fault)
    }

    pub(in crate::graphics) fn wait_for_fault_cut(
        &self,
        fault: memory::CpuGuardFault,
    ) -> Result<Option<NativeRawPage>, BootFault> {
        let page = self.cuts.wait(fault)?;
        if let Some(raw) = &page {
            raw.trace_loan()?;
        }
        Ok(page)
    }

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
    ) -> Result<Option<NativeRawPage>, BootFault> {
        if fault_page.max_bytes != PAGE_SIZE {
            return Ok(None);
        }
        let address = fault_page.address;
        let page = address..add(address, PAGE_SIZE)?;
        let state = self.authority.lock()?;
        let Some(writer) = raw_writer(&state, fault_page, &page)? else {
            return Ok(None);
        };
        let releases = self.releases.lock();
        let mut patches = Vec::new();
        for (range, owner) in state.raw.overlaps(page) {
            if !owner.0.is_live() || !owner.0.direct_publication(true) {
                return Ok(None);
            }
            let span = owner.0.cpu_slice(range.start, range.end - range.start)?;
            if !append_loan(
                &releases.ranges,
                writer,
                (range.start - address) as usize,
                &span,
                &mut patches,
            )? {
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
            demand: Demand::Live,
        };
        drop(releases);
        drop(state);
        ready.trace_loan()?;
        Ok(Some(ready))
    }

    pub(in crate::graphics) fn pending_receipt(
        &self,
        page: &mut NativeRawPage,
    ) -> Result<Option<nvn::HostObservation>, BootFault> {
        let pending = super::readiness::first_pending(page.receipts())?;
        if pending.is_some() {
            match std::mem::replace(&mut page.demand, Demand::Recorded) {
                Demand::Admitted(waiters) => {
                    for wait in waiters {
                        wait.record();
                    }
                }
                Demand::Live => self.record_live_wait(page)?,
                Demand::Recorded => {}
            }
        }
        Ok(pending)
    }

    fn record_live_wait(&self, page: &NativeRawPage) -> Result<(), BootFault> {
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
        Ok(())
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

fn raw_writer<'a>(
    state: &'a State,
    fault_page: memory::CpuGuardFault,
    page: &Range<u64>,
) -> Result<Option<&'a WriteReceipt>, BootFault> {
    let address = page.start;
    if state.guards.at(address) != Some(&fault_page.generation)
        || state.pending_publication_overlap(page.clone())
        || state
            .images
            .get(&address)
            .is_some_and(|row| !row.is_empty())
    {
        return Ok(None);
    }
    state
        .versions
        .at(address)
        .map(Some)
        .ok_or_else(|| fault("missing native raw CPU page receipt"))
}

fn append_loan(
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

impl NativeRawPage {
    fn trace_loan(&self) -> Result<(), BootFault> {
        if platform::frame_trace::event_enabled("nvn_fault_release_loan") {
            let required = self
                .receipts()
                .map(|receipt| receipt.value())
                .max()
                .unwrap();
            platform::frame_trace::event(
                "nvn_fault_release_loan",
                format_args!(
                    "page={} generation={} fault_tid={} batch={} required={required} ranges={} detached=true",
                    self.fault.address,
                    self.fault.generation,
                    self.fault.tid,
                    self.writer.0.value(),
                    self.patches.len(),
                ),
            );
        }
        self.trace_points("nvn_native_point_loan")
    }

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
