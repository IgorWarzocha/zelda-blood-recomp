use super::{
    super::residency::{Packing, RegionKey},
    *,
};
use std::collections::HashMap;

struct PendingPage {
    address: u64,
    generation: u64,
    submission: WriteReceipt,
    // (page offset, tightly packed GPU staging range)
    patches: Vec<(usize, Range<usize>)>,
    known: Vec<(usize, Vec<u8>)>,
}

pub(in crate::graphics) struct PagePublication {
    pages: Vec<PendingPage>,
    readback: Option<nvn::Readback>,
    scope: Vec<Range<u64>>,
    codecs: Vec<(Range<usize>, Packing)>,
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
        let native = self
            .readback
            .map(nvn::Readback::publish)
            .transpose()
            .map_err(fault)?;
        let mut last = None;
        for page in &self.pages {
            if !page.known.is_empty() && last != Some(page.submission.0.value()) {
                if !page.submission.0.wait_timeout(u64::MAX).map_err(fault)? {
                    return Err(fault("NVN publication producer did not complete"));
                }
                last = Some(page.submission.0.value());
            }
        }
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
                && work.known.is_empty()
            {
                if *offset > PAGE_SIZE as usize || patch.len() > PAGE_SIZE as usize - *offset {
                    return Err(fault("NVN publication patch exceeds page"));
                }
                direct += patch.len();
                pages.push(PageBytes { work, masked: None });
                continue;
            }
            if work.patches.is_empty() && work.known.len() == 1 {
                pages.push(PageBytes { work, masked: None });
                continue;
            }
            let mut bytes = vec![0; PAGE_SIZE as usize];
            let mut ranges = Vec::with_capacity(work.patches.len() + work.known.len());
            for (offset, patch) in &work.patches {
                let range = *offset..*offset + patch.len();
                bytes[range.clone()].copy_from_slice(source.slice(patch.clone()));
                ranges.push(range);
            }
            for (offset, data) in &work.known {
                let range = *offset..*offset + data.len();
                bytes[range.clone()].copy_from_slice(data);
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

impl Resources {
    pub(super) fn begin_publication(
        &mut self,
        device: &mut nvn::Device,
        address: u64,
        size: u64,
    ) -> Result<Option<PagePublication>, BootFault> {
        let scopes = scopes([(address, size)])?;
        self.begin_scopes(device, scopes)
    }

    pub(super) fn begin_scopes(
        &mut self,
        device: &mut nvn::Device,
        scopes: Vec<Range<u64>>,
    ) -> Result<Option<PagePublication>, BootFault> {
        let mut pages = Vec::new();
        let mut buffers: Vec<CpuSpan> = Vec::new();
        let mut offset = 0usize;
        let mut known_bytes = 0;
        let mut loan = WordLoan::new(self.space.as_ref(), None);
        for (address, generation) in scopes
            .iter()
            .flat_map(|s| self.coherence.guards.overlaps(s.clone()))
            .flat_map(|(span, generation)| {
                span.step_by(PAGE_SIZE as usize)
                    .map(move |a| (a, *generation))
            })
        {
            let submission = self
                .coherence
                .versions
                .at(address)
                .ok_or_else(|| fault("missing NVN page receipt"))?
                .clone();
            let mut patches = Vec::new();
            let mut known = Vec::new();
            for (range, owner) in self.coherence.raw.overlaps(address..address + PAGE_SIZE) {
                let size = range.end - range.start;
                let physical = owner.0.cpu_slice(range.start, size)?.address();
                let mut cursor = range.start;
                for (part, data) in self
                    .aliases
                    .publication_bytes(physical..physical + size, &mut loan)
                {
                    let start = range.start + part.start - physical;
                    append_read(
                        &owner.0,
                        cursor..start,
                        address,
                        &mut patches,
                        &mut offset,
                        &mut buffers,
                    )?;
                    cursor = start + data.len() as u64;
                    known_bytes += data.len();
                    known.push(((start - address) as usize, data));
                }
                append_read(
                    &owner.0,
                    cursor..range.end,
                    address,
                    &mut patches,
                    &mut offset,
                    &mut buffers,
                )?;
            }
            pages.push(PendingPage {
                address,
                generation,
                submission,
                patches,
                known,
            });
        }
        drop(loan);
        if pages.is_empty() {
            return Ok(None);
        }
        let spans = buffers
            .into_iter()
            .map(|r| r.pool.cpu_slice(r.range.start, r.size()))
            .collect::<Result<Vec<_>, _>>()?;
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
            for image in self
                .coherence
                .images
                .get(&page.address)
                .into_iter()
                .flatten()
            {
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
        let snapshot = match &pages[..] {
            [page] if known_bytes == 0 => self
                .aliases
                .observe_raw(&sources, page.submission.0.value()),
            _ => None,
        };
        let producer_copy = snapshot.is_some();
        let readback = match snapshot {
            Some(read) => Some(read),
            None if sources.is_empty() => None,
            None => Some(
                self.with_texel_read(device, &spans, None, |device, prefix| {
                    device
                        .begin_read_resources_after(prefix, &sources)
                        .map_err(fault)
                })?,
            ),
        };
        if platform::frame_trace::event_enabled("nvn_cpu_readback") {
            platform::frame_trace::event(
                "nvn_cpu_readback",
                format_args!(
                    "first_page={} first_patch={:?} pages={} sources={} raw_bytes={raw_bytes} image_bytes={} newest_producer={} readback_batch={} producer_copy={producer_copy} proved_bytes={known_bytes}",
                    pages[0].address,
                    pages[0]
                        .patches
                        .first()
                        .map(|(at, r)| (*at, r.len()))
                        .or_else(|| pages[0].known.first().map(|(at, data)| (*at, data.len()))),
                    pages.len(),
                    sources.len(),
                    native_offset - raw_bytes,
                    pages.iter().map(|p| p.submission.0.value()).max().unwrap(),
                    readback.as_ref().map_or(0, |read| read.receipt().value()),
                ),
            );
        }
        Ok(Some(PagePublication {
            pages,
            readback,
            scope: scopes,
            codecs,
        }))
    }
}

impl Coherence {
    pub(super) fn commit_publication(
        &mut self,
        space: &SharedSpace,
        ready: ReadyPage,
    ) -> Result<bool, BootFault> {
        let mut memory = locked_space(space)?;
        let guard = memory
            .cpu_guard()
            .ok_or_else(|| fault("missing armed NVN CPU guard"))?;
        let mut complete = true;
        for page in ready.pages {
            let address = page.work.address;
            let Some(&generation) = self.guards.at(address) else {
                continue;
            };
            if generation != page.work.generation
                || self.versions.at(address) != Some(&page.work.submission)
            {
                complete = false;
                continue;
            }
            if let Some((bytes, ranges)) = &page.masked {
                memory
                    .canonical_write_ranges(GuestAddr::new(address), bytes, ranges)
                    .map_err(mem)?;
            } else if let [(offset, bytes)] = page.work.known.as_slice() {
                memory
                    .canonical_write(GuestAddr::new(address + *offset as u64), bytes)
                    .map_err(mem)?;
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
            let span = address..address + PAGE_SIZE;
            self.guards.remove(span.clone());
            self.versions.remove(span.clone());
            self.raw.remove(span);
            self.images.remove(&address);
        }
        Ok(complete
            && ready
                .scope
                .into_iter()
                .all(|span| self.guards.overlaps(span).next().is_none()))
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
