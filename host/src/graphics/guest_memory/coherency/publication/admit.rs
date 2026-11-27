//! Capture exact CPU consumers before recording their visibility work.
use super::*;

impl Resources {
    pub(in crate::graphics::guest_memory::coherency) fn begin_publication(
        &mut self,
        device: &mut nvn::Device,
        address: u64,
        size: u64,
    ) -> Result<Option<PagePublication>, BootFault> {
        let scopes = scopes([(address, size)])?;
        self.begin_scopes(device, scopes)
    }

    pub(in crate::graphics::guest_memory::coherency) fn begin_scopes(
        &mut self,
        device: &mut nvn::Device,
        scopes: Vec<Range<u64>>,
    ) -> Result<Option<PagePublication>, BootFault> {
        self.begin_observation(device, scopes, None)
    }

    pub(in crate::graphics::guest_memory::coherency) fn begin_observation(
        &mut self,
        device: &mut nvn::Device,
        scopes: Vec<Range<u64>>,
        native_fault: Option<memory::CpuGuardFault>,
    ) -> Result<Option<PagePublication>, BootFault> {
        let fault_page = native_fault.map(|fault| fault.address);
        let native_read = native_fault.is_some_and(|fault| !fault.write);
        let authority = self.coherence.authority.clone();
        let state = authority.lock()?;
        let mut pages = Vec::new();
        let mut direct = true;
        let mut direct_sources = Vec::new();
        let mut observed = BTreeMap::<u64, Vec<(u64, Range<u64>)>>::new();
        let single_page = matches!(scopes.as_slice(), [r] if r.end - r.start == PAGE_SIZE);
        for (address, generation) in scopes
            .iter()
            .flat_map(|s| state.guards.overlaps(s.clone()))
            .flat_map(|(span, generation)| {
                span.step_by(PAGE_SIZE as usize)
                    .map(move |a| (a, *generation))
            })
        {
            let submission = state
                .versions
                .at(address)
                .ok_or_else(|| fault("missing NVN page receipt"))?
                .clone();
            let mut mapped = Vec::new();
            direct &= state.images.get(&address).is_none_or(Vec::is_empty);
            if direct {
                for (range, owner) in state.raw.overlaps(address..address + PAGE_SIZE) {
                    if !owner.0.direct_publication(single_page) {
                        direct = false;
                        break;
                    }
                    let span = owner.0.cpu_slice(range.start, range.end - range.start)?;
                    mapped.push(((range.start - address) as usize, span));
                    if native_read || fault_page.is_none() || fault_page == Some(address) {
                        observed
                            .entry(address)
                            .or_default()
                            .push((owner.0.serial, range.clone()));
                    }
                }
                direct &= !mapped.is_empty();
                direct_sources.push(mapped);
            }
            pages.push(PendingPage {
                address,
                generation,
                submission,
                patches: Vec::new(),
                direct: Vec::new(),
            });
        }
        if pages.is_empty() {
            return Ok(None);
        }
        if direct {
            // No authority or address-space owner crosses the GPU release.
            drop(state);
            let mut missing = Vec::new();
            let qualify =
                |aliases: &residency::Aliases, pages: &mut [PendingPage], gaps: &mut Vec<_>| {
                    gaps.clear();
                    for (page, sources) in pages.iter_mut().zip(&direct_sources) {
                        page.direct.clear();
                        for (at, span) in sources {
                            aliases.collect_direct_patches(span, *at, &mut page.direct, gaps)?;
                        }
                    }
                    Ok::<_, BootFault>(())
                };
            qualify(&self.aliases, &mut pages, &mut missing)?;
            let retained = missing.is_empty();
            if !retained {
                self.prepare_host_read(device, &missing)?;
                qualify(&self.aliases, &mut pages, &mut missing)?;
            }
            if !missing.is_empty() {
                // An alias acquisition changed a retained piece. Use the
                // original full direct release, never partially publish a page.
                let original = direct_sources
                    .iter()
                    .flatten()
                    .map(|(_, span)| span.clone())
                    .collect::<Vec<_>>();
                self.prepare_host_read(device, &original)?;
                qualify(&self.aliases, &mut pages, &mut missing)?;
                if !missing.is_empty() {
                    return Err(fault("CPU read has no accepted host release"));
                }
            }
            // A complete direct publication can depend on multiple distinct
            // writers. Remember every original raw fragment separately.
            let blocked_read = observed
                .iter()
                .flat_map(|(&address, ranges)| {
                    self.coherence.fault_releases.remember(
                        address,
                        ranges,
                        native_read || fault_page.is_none(),
                    )
                })
                .collect();
            if let Some(address) = fault_page
                && let Some(page) = pages.iter().find(|page| page.address == address)
                && !page.direct.is_empty()
                && retained
            {
                let writer_ranges = page
                    .direct
                    .iter()
                    .filter(|patch| patch.release.receipt().value() == page.submission.0.value())
                    .count();
                platform::frame_trace::event(
                    "nvn_fault_release_loan",
                    format_args!(
                        "page={address} batch={} ranges={} writer_ranges={writer_ranges}",
                        page.submission.0.value(),
                        page.direct.len()
                    ),
                );
            }
            // Every current direct fragment carries its own producer point.
            // A real CPU publication (native or SDK) may use those retained
            // releases; writes still recheck all dirty bytes before unguarding.
            if retained {
                for page in &mut pages {
                    for patch in &mut page.direct {
                        patch.point = patch
                            .release
                            .native_observation(&patch.span, &page.submission.0);
                        if let Some(point) = &patch.point {
                            platform::frame_trace::event(
                                "nvn_native_point_loan",
                                format_args!(
                                    "page={} generation={} batch={} after_program={} after_command={} report_bytes={} publication_start={} bytes={}",
                                    page.address,
                                    page.generation,
                                    point.value(),
                                    point.producer_position().unwrap(),
                                    point.producer_command().unwrap(),
                                    point.report_bytes(),
                                    page.address + patch.at as u64,
                                    patch.span.size(),
                                ),
                            );
                        }
                    }
                }
            }
            return Ok(Some(PagePublication {
                pages,
                readback: None,
                scope: scopes,
                codecs: Vec::new(),
                blocked_read,
                fragment_loan: None,
            }));
        }
        // A direct publication owns exact slices and receipts, not a staging
        // layout. Only the real DMA/image fallback needs packed offsets.
        let mut buffers = Vec::new();
        let mut offset = 0;
        for page in &mut pages {
            for (range, owner) in state.raw.overlaps(page.address..page.address + PAGE_SIZE) {
                append_read(
                    &owner.0,
                    range,
                    page.address,
                    &mut page.patches,
                    &mut offset,
                    &mut buffers,
                )?;
            }
        }
        let trial = fragment_loan::enabled(native_fault, &buffers, offset);
        let trial_start = fragment_loan::Started::trace(trial, &buffers);
        let spans = buffers
            .into_iter()
            .map(|r| r.pool.cpu_slice(r.range.start, r.size()))
            .collect::<Result<Vec<_>, _>>()?;
        if fault_page == Some(pages[0].address)
            && offset != 0
            && offset <= direct::FAULT_LOAN_BYTES
            && (spans.len() <= direct::FAULT_LOAN_SPANS || trial)
            && (!trial || native_fault.is_some_and(|fault| fault.generation == pages[0].generation))
            && pages.iter().all(|page| {
                !page.patches.is_empty()
                    && state.images.get(&page.address).is_none_or(Vec::is_empty)
                    && (!trial
                        || !state
                            .pending_publication_overlap(page.address..page.address + PAGE_SIZE))
            })
            && self.aliases.observes_only_raw(&spans)
        {
            let newest = &pages
                .iter()
                .max_by_key(|page| page.submission.0.value())
                .unwrap()
                .submission
                .0;
            if let Some(release) = device.lend_observed_host_raw(newest, &spans)
                && pages
                    .iter()
                    .all(|page| release.same_timeline(&page.submission.0))
            {
                let newest = newest.value();
                // Publish the exact release under the same live page
                // authority used to qualify the loan. A concurrent detached
                // publisher may revoke it after this cut; commit rechecks
                // that exact identity rather than reacquiring a release.
                let visible = self.aliases.record_observed_host_raw(&spans, &release);
                drop(state);
                direct::lend_packed_raw(&mut pages, &spans, &visible)?;
                let fragment_loan = trial_start.zip(native_fault).map(|(start, fault)| {
                    fragment_loan::Receipt::admitted(
                        start,
                        fault,
                        spans.len(),
                        offset,
                        release.value(),
                    )
                });
                platform::frame_trace::event(
                    "nvn_fault_bulk_release_loan",
                    format_args!(
                        "first_page={} pages={} sources={} raw_bytes={offset} newest_producer={newest} release={} fragmented_trial={trial}",
                        pages[0].address,
                        pages.len(),
                        spans.len(),
                        release.value(),
                    ),
                );
                return Ok(Some(PagePublication {
                    pages,
                    readback: None,
                    scope: scopes,
                    codecs: Vec::new(),
                    blocked_read: Vec::new(),
                    fragment_loan,
                }));
            }
        }
        let mut sources = spans
            .iter()
            .cloned()
            .map(nvn::ReadResource::Buffer)
            .collect::<Vec<_>>();
        let mut image_offsets = HashMap::<RegionKey, usize>::new();
        let raw_bytes = offset;
        let mut native_offset = offset;
        let mut codecs = Vec::new();
        for page in &mut pages {
            for image in state.images.get(&page.address).into_iter().flatten() {
                let base = match image_offsets.entry(image.read.key) {
                    std::collections::hash_map::Entry::Occupied(known) => *known.get(),
                    std::collections::hash_map::Entry::Vacant(slot) => {
                        sources.push(nvn::ReadResource::Texture {
                            surface: image.read.surface.clone(),
                            region: image.read.region,
                        });
                        let base = offset;
                        offset = advance(offset, image.read.bytes)?;
                        let packing = image.read.packing;
                        let native_end =
                            advance(native_offset, packing.native_bytes(image.read.bytes))?;
                        codecs.push((native_offset..native_end, packing));
                        native_offset = native_end;
                        slot.insert(base);
                        base
                    }
                };
                for part in &*image.parts {
                    let source = base + part.packed;
                    let bytes = (part.cpu.end - part.cpu.start) as usize;
                    let at = (part.cpu.start - page.address) as usize;
                    page.patches.push((at, source..source + bytes));
                }
            }
        }
        let trace_readback = platform::frame_trace::event_enabled("nvn_cpu_readback");
        let fragment_trace = trace_readback
            .then(|| {
                fragment_trace::capture(
                    native_fault,
                    &pages,
                    &state,
                    &self.aliases,
                    device,
                    spans.len(),
                    raw_bytes,
                )
            })
            .flatten();
        drop(state);
        let readback = if sources.is_empty() {
            None
        } else {
            Some(
                self.with_texel_read(device, &spans, None, |device, prefix| {
                    device
                        .begin_read_resources_after(prefix, &sources)
                        .map_err(fault)
                })?,
            )
        };
        if trace_readback {
            platform::frame_trace::event(
                "nvn_cpu_readback",
                format_args!(
                    "first_page={} first_patch={:?} pages={} sources={} raw_bytes={raw_bytes} image_bytes={} newest_producer={} readback_batch={} producer_copy=false",
                    pages[0].address,
                    pages[0].patches.first().map(|(at, r)| (*at, r.len())),
                    pages.len(),
                    sources.len(),
                    native_offset - raw_bytes,
                    pages.iter().map(|p| p.submission.0.value()).max().unwrap(),
                    readback.as_ref().map_or(0, |read| read.receipt().value()),
                ),
            );
        }
        if let Some(trace) = fragment_trace {
            trace.accepted(readback.as_ref());
        }
        Ok(Some(PagePublication {
            pages,
            readback,
            scope: scopes,
            codecs,
            blocked_read: Vec::new(),
            fragment_loan: None,
        }))
    }
}
