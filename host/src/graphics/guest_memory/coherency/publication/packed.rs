//! One canonical packing for raw DMA or an already accepted bounded host loan.
use super::*;

// An existing host release helps only bounded mapped reads. Keep general
// uncached raw traffic on gathered DMA.
const FAULT_LOAN_BYTES: usize = 32 * 1024;
const FAULT_LOAN_SPANS: usize = 64;

pub(super) struct PackedRaw {
    pub(super) spans: Vec<nvn::PhysicalSlice>,
    pub(super) bytes: usize,
}

impl PackedRaw {
    pub(super) fn capture<const AT_CUT: bool>(
        state: &State,
        pages: &mut [PendingPage],
    ) -> Result<Option<Self>, BootFault> {
        let mut buffers = Vec::new();
        let mut bytes = 0;
        for page in pages {
            for (range, owner) in state.raw.overlaps(page.address..page.address + PAGE_SIZE) {
                if AT_CUT && !owner.0.is_live() {
                    return Ok(None);
                }
                append_read(
                    &owner.0,
                    range,
                    page.address,
                    &mut page.patches,
                    &mut bytes,
                    &mut buffers,
                )?;
                if AT_CUT && (bytes > FAULT_LOAN_BYTES || buffers.len() > FAULT_LOAN_SPANS) {
                    return Ok(None);
                }
            }
        }
        let spans = buffers
            .into_iter()
            .map(|r| r.pool.cpu_slice(r.range.start, r.size()))
            .collect::<Result<_, _>>()?;
        Ok(Some(Self { spans, bytes }))
    }

    pub(super) fn lend(
        &self,
        state: &State,
        aliases: &residency::Aliases,
        device: &nvn::Device,
        pages: &mut [PendingPage],
    ) -> Result<Option<nvn::Submission>, BootFault> {
        if self.bytes == 0
            || self.bytes > FAULT_LOAN_BYTES
            || self.spans.len() > FAULT_LOAN_SPANS
            || pages.iter().any(|page| {
                page.patches.is_empty()
                    || state
                        .images
                        .get(&page.address)
                        .is_some_and(|rows| !rows.is_empty())
            })
            || !aliases.observes_only_raw(&self.spans)
        {
            return Ok(None);
        }
        let newest = &pages
            .iter()
            .max_by_key(|p| p.submission.0.value())
            .unwrap()
            .submission
            .0;
        let Some(release) = device.lend_observed_host_raw(newest, &self.spans) else {
            return Ok(None);
        };
        if pages
            .iter()
            .any(|p| !release.same_timeline(&p.submission.0))
        {
            return Ok(None);
        }
        let mut visible = aliases.host_visible.lock();
        visible.fill_raw_release_gaps(&self.spans, &release);
        if !direct::lend_packed_raw(pages, &self.spans, &visible.ranges)? {
            for page in pages {
                page.direct.clear();
            }
            return Ok(None);
        }
        Ok(Some(release))
    }
}

impl Resources {
    pub(in crate::graphics::guest_memory::coherency) fn lend_wide_fault_cut(
        &self,
        device: &nvn::Device,
        batch: u64,
        fault_page: memory::CpuGuardFault,
    ) -> Result<Option<(PagePublication, u64)>, BootFault> {
        let state = self.coherence.authority.lock()?;
        let scope = state.native_fault_scope(fault_page)?;
        let width = scope.end - scope.start;
        if width <= PAGE_SIZE
            || width > memory::CpuGuardFault::OBSERVATION_WINDOW_BYTES
            || state.pending_publication_overlap(scope.clone())
        {
            return Ok(None);
        }
        // Native scope selection proved contiguous current guard and writer.
        let writer = state
            .versions
            .at(scope.start)
            .ok_or_else(|| fault("missing original wide native page receipt"))?;
        let mut pages: Vec<_> = scope
            .clone()
            .step_by(PAGE_SIZE as usize)
            .map(|address| PendingPage::new(address, fault_page.generation, writer.clone()))
            .collect();
        let Some(packed) = PackedRaw::capture::<true>(&state, &mut pages)? else {
            return Ok(None);
        };
        let Some(release) = packed.lend(&state, &self.aliases, device, &mut pages)? else {
            return Ok(None);
        };
        if platform::frame_trace::event_enabled("nvn_fault_cut_range") {
            platform::frame_trace::event(
                "nvn_fault_cut_range",
                format_args!(
                    "page={} generation={} fault_tid={} batch={batch} writer={} release={} pages={} raw_bytes={} sources={} write={}",
                    fault_page.address,
                    fault_page.generation,
                    fault_page.tid,
                    writer.0.value(),
                    release.value(),
                    pages.len(),
                    packed.bytes,
                    packed.spans.len(),
                    fault_page.write,
                ),
            );
        }
        Ok(Some((
            PagePublication {
                pages,
                source: Captured::Mapped,
                scope: vec![scope],
                blocked_read: Vec::new(),
            },
            width,
        )))
    }
}
