use super::{
    super::residency::{Packing, RegionKey},
    *,
};
use std::collections::HashMap;
mod admit;
mod bulk;
mod direct;
mod native_raw;
pub(in crate::graphics) use native_raw::{NativeRawPage, NativeRawPublication};
mod readiness;
use direct::{DirectPatch, publish_direct};

struct PendingPage {
    address: u64,
    generation: u64,
    submission: WriteReceipt,
    // (page offset, tightly packed GPU staging range)
    patches: Vec<(usize, Range<usize>)>,
    direct: Vec<DirectPatch>,
}

pub(in crate::graphics) struct PagePublication {
    pages: Vec<PendingPage>,
    readback: Option<nvn::Readback>,
    scope: Vec<Range<u64>>,
    codecs: Vec<(Range<usize>, Packing)>,
    blocked_read: Vec<fault_release::BlockedRead>,
}

pub(in crate::graphics) struct ReadyRaw {
    work: PagePublication,
    direct: bool,
}

impl ReadyRaw {
    pub(in crate::graphics) fn batch(&self) -> Option<u64> {
        self.work
            .readback
            .as_ref()
            .map(|read| read.receipt().value())
            .or_else(|| {
                self.work
                    .direct_observations()
                    .map(|receipt| receipt.value())
                    .max()
            })
    }

    pub(in crate::graphics) fn direct(&self) -> bool {
        self.direct
    }
}

struct PageBytes {
    work: PendingPage,
    masked: Option<(Vec<u8>, Vec<Range<usize>>)>,
}

struct Published {
    native: Option<nvn::PublishedReadback>,
    decoded: Vec<u8>,
    split: usize,
}

impl Published {
    fn slice(&self, range: Range<usize>) -> &[u8] {
        if range.start < self.split {
            &self.native.as_ref().unwrap().bytes()[range]
        } else {
            &self.decoded[range.start - self.split..range.end - self.split]
        }
    }
}

pub(in crate::graphics) struct ReadyPage {
    source: Published,
    pages: Vec<PageBytes>,
    scope: Vec<Range<u64>>,
}

impl PagePublication {
    pub(in crate::graphics) fn finish(self) -> Result<ReadyPage, BootFault> {
        self.finish_timeout(u64::MAX)
    }

    pub(in crate::graphics) fn finish_ready(self) -> Result<ReadyPage, BootFault> {
        self.finish_timeout(0)
    }

    pub(in crate::graphics) fn inline_direct(&self) -> bool {
        self.readback.is_none()
            && self.codecs.is_empty()
            && matches!(self.pages.as_slice(), [page] if !page.direct.is_empty())
    }

    pub(in crate::graphics) fn into_ready_raw(self) -> Result<ReadyRaw, Self> {
        // All image sources contribute a codec, including ones that need
        // no conversion. A raw readback has no borrowed mapped patches.
        let direct = self.readback.is_none()
            && !self.pages.is_empty()
            && self
                .pages
                .iter()
                .all(|page| !page.direct.is_empty() && page.patches.is_empty());
        if self.codecs.is_empty() && (self.readback.is_some() || direct) {
            Ok(ReadyRaw { work: self, direct })
        } else {
            Err(self)
        }
    }

    fn finish_timeout(self, ns: u64) -> Result<ReadyPage, BootFault> {
        // The SDK finish path may not have visited the native worker's poll.
        // Record only actual waits, not merely prepared publication work.
        if !self.blocked_read.is_empty() {
            let _ = self.pending_native_receipt()?;
        }
        for receipt in self.direct_observations() {
            if !receipt.wait_timeout(ns).map_err(fault)? {
                return Err(fault("NVN exact host observation did not complete"));
            }
        }
        let native = self
            .readback
            .map(|readback| readback.publish_timeout(ns))
            .transpose()
            .map_err(fault)?;
        let mut decoded = Vec::new();
        let split = self
            .codecs
            .iter()
            .find(|(_, p)| !p.direct())
            .map_or(usize::MAX, |(r, _)| r.start);
        for (r, packing) in self.codecs.into_iter().skip_while(|(r, _)| r.start < split) {
            packing.append(&native.as_ref().unwrap().bytes()[r], &mut decoded);
        }
        let source = Published {
            native,
            decoded,
            split,
        };
        let mut pages = Vec::with_capacity(self.pages.len());
        let mut direct = 0usize;
        for work in self.pages {
            if let [(offset, patch)] = work.patches.as_slice()
                && work.direct.is_empty()
            {
                if *offset > PAGE_SIZE as usize || patch.len() > PAGE_SIZE as usize - *offset {
                    return Err(fault("NVN publication patch exceeds page"));
                }
                direct += patch.len();
                pages.push(PageBytes { work, masked: None });
                continue;
            }
            if !work.direct.is_empty() {
                pages.push(PageBytes { work, masked: None });
                continue;
            }
            let mut bytes = vec![0; PAGE_SIZE as usize];
            let mut ranges = Vec::with_capacity(work.patches.len());
            for (offset, patch) in &work.patches {
                let range = *offset..*offset + patch.len();
                bytes[range.clone()].copy_from_slice(source.slice(patch.clone()));
                ranges.push(range);
            }
            merge(&mut ranges);
            pages.push(PageBytes {
                work,
                masked: Some((bytes, ranges)),
            });
        }
        if platform::frame_trace::event_enabled("nvn_publication_bytes") {
            platform::frame_trace::event(
                "nvn_publication_bytes",
                format_args!(
                    "publication_mapped={} single_patch_bytes={direct} pages={}",
                    source
                        .native
                        .as_ref()
                        .map_or(0, |native| native.bytes().len()),
                    pages.len()
                ),
            );
        }
        Ok(ReadyPage {
            source,
            pages,
            scope: self.scope,
        })
    }
}

impl Coherence {
    pub(super) fn commit_publication(
        &mut self,
        aliases: &mut residency::Aliases,
        space: &SharedSpace,
        ready: ReadyPage,
    ) -> Result<bool, BootFault> {
        let mut memory = locked_space(space)?;
        self.commit_publication_under(aliases, &mut memory, ready)
    }

    pub(super) fn commit_publication_under(
        &mut self,
        aliases: &mut residency::Aliases,
        memory: &mut memory::AddressSpace,
        ready: ReadyPage,
    ) -> Result<bool, BootFault> {
        self.authority
            .commit_ready::<false>(&aliases.host_visible, memory, ready)
            .map(|(committed, _)| committed)
    }
}

impl Authority {
    fn commit_ready<const DETACHED: bool>(
        &self,
        releases: &residency::HostReleases,
        memory: &mut memory::AddressSpace,
        ready: ReadyPage,
    ) -> Result<(bool, usize), BootFault> {
        let mut state = self.lock()?;
        let guard = memory
            .cpu_guard()
            .ok_or_else(|| fault("missing armed NVN CPU guard"))?;
        let mut complete = true;
        let mut written = 0;
        let (mut runs, mut joined) = (0, 0);
        let mut pages = ready.pages.as_slice();
        while let Some((page, rest)) = pages.split_first() {
            let n =
                state.publish_run::<DETACHED>(memory, releases, &guard, &ready.source, pages)?;
            if n != 0 {
                runs += 1;
                joined += n;
                if DETACHED {
                    written += n;
                }
                pages = &pages[n..];
                continue;
            }
            pages = rest;
            let address = page.work.address;
            let Some(&generation) = state.guards.at(address) else {
                continue;
            };
            if generation != page.work.generation
                || state.versions.at(address) != Some(&page.work.submission)
                || (DETACHED && state.pending_publication_overlap(address..address + PAGE_SIZE))
                || page.work.direct.iter().any(|patch| {
                    releases
                        .observation(patch.range())
                        .is_none_or(|current| current != patch.release)
                })
            {
                complete = false;
                continue;
            }
            if let Some((bytes, ranges)) = &page.masked {
                memory
                    .canonical_write_ranges(GuestAddr::new(address), bytes, ranges)
                    .map_err(mem)?;
            } else if !page.work.direct.is_empty() {
                publish_direct(memory, address, &page.work.direct)?;
            } else {
                let (offset, patch) = &page.work.patches[0];
                memory
                    .canonical_write(
                        GuestAddr::new(address + *offset as u64),
                        ready.source.slice(patch.clone()),
                    )
                    .map_err(mem)?;
            }
            if !guard
                .release(address, PAGE_SIZE, generation)
                .map_err(fault)?
            {
                return Err(fault(("NVN CPU guard changed before publication", address)));
            }
            state.published_range(releases, address..address + PAGE_SIZE)?;
            if DETACHED {
                written += 1;
            }
            if platform::frame_trace::event_enabled("nvn_native_point_publish") {
                for patch in &page.work.direct {
                    if let Some(point) = &patch.point {
                        platform::frame_trace::event(
                            "nvn_native_point_publish",
                            format_args!(
                                "page={address} generation={generation} batch={} after_program={} after_command={} report_bytes={} publication_start={} publication_bytes={} physical_complete={}",
                                point.value(),
                                point.producer_position().unwrap(),
                                point.producer_command().unwrap(),
                                point.report_bytes(),
                                address + patch.at as u64,
                                patch.span.size(),
                                point.physical_completed().map_err(fault)?
                            ),
                        );
                    }
                }
            }
            if !page.work.direct.is_empty()
                && platform::frame_trace::event_enabled("nvn_cpu_direct_raw")
            {
                platform::frame_trace::event(
                    "nvn_cpu_direct_raw",
                    format_args!(
                        "page={address} fragments={} bytes={} newest_producer={}",
                        page.work.direct.len(),
                        page.work
                            .direct
                            .iter()
                            .map(|patch| patch.span.size())
                            .sum::<u64>(),
                        page.work.submission.0.value(),
                    ),
                );
            }
        }
        if runs > 0 && platform::frame_trace::event_enabled("nvn_cpu_bulk_commit") {
            platform::frame_trace::event(
                "nvn_cpu_bulk_commit",
                format_args!("runs={runs} pages={joined}"),
            );
        }
        let committed = complete
            && ready
                .scope
                .into_iter()
                .all(|span| state.guards.overlaps(span).next().is_none());
        Ok((committed, written))
    }
}

fn append_read(
    pool: &Arc<Pool>,
    range: Range<u64>,
    page: u64,
    patches: &mut Vec<(usize, Range<usize>)>,
    offset: &mut usize,
    buffers: &mut Vec<CpuSpan>,
) -> Result<(), BootFault> {
    if range.is_empty() {
        return Ok(());
    }
    let end = advance(*offset, length(range.end - range.start)?)?;
    patches.push(((range.start - page) as usize, *offset..end));
    if let Some(prev) = buffers.last_mut()
        && prev.pool.serial == pool.serial
        && prev.range.end == range.start
    {
        prev.range.end = range.end;
    } else {
        buffers.push(CpuSpan {
            pool: pool.clone(),
            range,
        });
    }
    *offset = end;
    Ok(())
}

pub(super) fn scopes(
    ranges: impl IntoIterator<Item = (u64, u64)>,
) -> Result<Vec<Range<u64>>, BootFault> {
    let mut spans = Vec::new();
    for (start, bytes) in ranges {
        if bytes != 0 {
            let end = add(start, bytes)?
                .checked_next_multiple_of(PAGE_SIZE)
                .ok_or_else(|| fault("NVN guard end overflow"))?;
            spans.push((start & !(PAGE_SIZE - 1))..end);
        }
    }
    spans.sort_unstable_by_key(|r| r.start);
    let mut n = 0;
    for i in 0..spans.len() {
        if n != 0 && spans[i].start <= spans[n - 1].end {
            spans[n - 1].end = spans[n - 1].end.max(spans[i].end);
        } else {
            spans.swap(n, i);
            n += 1;
        }
    }
    spans.truncate(n);
    Ok(spans)
}

fn advance(start: usize, bytes: usize) -> Result<usize, BootFault> {
    start
        .checked_add(bytes)
        .ok_or_else(|| fault("NVN publication size overflow"))
}

fn merge(ranges: &mut Vec<Range<usize>>) {
    ranges.sort_unstable_by_key(|r| r.start);
    let mut out = 0;
    for i in 0..ranges.len() {
        if out != 0 && ranges[i].start <= ranges[out - 1].end {
            ranges[out - 1].end = ranges[out - 1].end.max(ranges[i].end);
        } else {
            ranges.swap(out, i);
            out += 1;
        }
    }
    ranges.truncate(out);
}
