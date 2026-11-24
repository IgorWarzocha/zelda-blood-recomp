//! Native reads whose exact mapped bytes already have live host releases.
//! The full original submissions still govern physical and fault readiness.
use super::{super::authority::Authority, *};
use residency::{HostReleases, HostVisible};

#[derive(Clone)]
pub(in crate::graphics) struct NativeRawPublication {
    authority: Authority,
    releases: HostReleases,
}

pub(in crate::graphics) struct NativeRawPage {
    fault: memory::CpuGuardFault,
    writer: WriteReceipt,
    patches: Vec<DirectPatch>,
    witnesses: Vec<HostVisible>,
}

impl Resources {
    pub(in crate::graphics) fn native_raw_publication(&self) -> NativeRawPublication {
        NativeRawPublication {
            authority: self.coherence.authority.clone(),
            releases: self.aliases.host_visible.clone(),
        }
    }
}

impl NativeRawPublication {
    pub(in crate::graphics) fn begin(
        &self,
        fault_page: memory::CpuGuardFault,
    ) -> Result<Option<NativeRawPage>, BootFault> {
        if fault_page.write || fault_page.max_bytes != PAGE_SIZE {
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
        let mut witnesses = Vec::new();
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
                patches.push(DirectPatch {
                    at: (range.start - address + offset) as usize,
                    span: span.slice(offset, part.end - part.start).map_err(fault)?,
                    release: release.receipt().clone(),
                });
                witnesses.push(release.clone());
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
            witnesses,
        };
        drop(releases);
        drop(state);
        if platform::frame_trace::event_enabled("nvn_fault_release_loan") {
            let required = ready.receipts().map(nvn::Submission::value).max().unwrap();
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
        Ok(Some(ready))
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
        if ready
            .patches
            .iter()
            .zip(&ready.witnesses)
            .any(|(patch, witness)| {
                let expected = patch.range();
                !releases
                    .ranges
                    .overlaps(expected.clone())
                    .next()
                    .is_some_and(|(part, current)| part == expected && current == witness)
            })
        {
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
    fn receipts(&self) -> impl Iterator<Item = &nvn::Submission> {
        self.patches
            .iter()
            .map(|patch| &patch.release)
            .chain(std::iter::once(&self.writer.0))
    }

    pub(in crate::graphics) fn pending_receipt(
        &self,
    ) -> Result<Option<nvn::Submission>, BootFault> {
        super::readiness::first_pending(self.receipts())
    }

    pub(in crate::graphics) fn finish_ready(&self) -> Result<(), BootFault> {
        super::readiness::verify_ready(self.receipts(), 0)
    }
}
