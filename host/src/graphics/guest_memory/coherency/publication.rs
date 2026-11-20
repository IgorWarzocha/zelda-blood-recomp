use super::{
    super::residency::{Packing, RegionKey},
    *,
};
use std::collections::HashMap;

struct PendingPage {
    address: u64,
    generation: u64,
    submission: u64,
    // (page offset, tightly packed GPU staging range)
    patches: Vec<(usize, Range<usize>)>,
}

pub(in crate::graphics) struct PagePublication {
    pages: Vec<PendingPage>,
    readback: nvn::Readback,
    scope: Vec<Range<u64>>,
    codecs: Vec<(Range<usize>, Packing)>,
}

struct PageBytes {
    work: PendingPage,
    masked: Option<(Vec<u8>, Vec<Range<usize>>)>,
}

struct Published {
    native: nvn::PublishedReadback,
    decoded: Vec<u8>,
    split: usize,
}

impl Published {
    fn slice(&self, range: Range<usize>) -> &[u8] {
        if range.start < self.split {
            &self.native.bytes()[range]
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
        let native = self.readback.publish().map_err(fault)?;
        let mut decoded = Vec::new();
        let split = self
            .codecs
            .iter()
            .find(|(_, p)| !p.direct())
            .map_or(usize::MAX, |(r, _)| r.start);
        for (r, packing) in self.codecs.into_iter().skip_while(|(r, _)| r.start < split) {
            packing.append(&native.bytes()[r], &mut decoded);
        }
        let source = Published {
            native,
            decoded,
            split,
        };
        let mut pages = Vec::with_capacity(self.pages.len());
        let mut direct = 0usize;
        for work in self.pages {
            if let [(offset, patch)] = work.patches.as_slice() {
                if *offset > PAGE_SIZE as usize || patch.len() > PAGE_SIZE as usize - *offset {
                    return Err(fault("NVN publication patch exceeds page"));
                }
                direct += patch.len();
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
                    source.native.bytes().len(),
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
        for (address, generation) in scopes
            .iter()
            .flat_map(|s| self.coherence.guards.overlaps(s.clone()))
            .flat_map(|(span, generation)| {
                span.step_by(PAGE_SIZE as usize)
                    .map(move |a| (a, *generation))
            })
        {
            let submission = *self
                .coherence
                .versions
                .at(address)
                .ok_or_else(|| fault("missing NVN page receipt"))?;
            let mut patches = Vec::new();
            for (range, owner) in self.coherence.raw.overlaps(address..address + PAGE_SIZE) {
                let r = CpuSpan {
                    pool: owner.0.clone(),
                    range,
                };
                let bytes = length(r.size())?;
                let end = advance(offset, bytes)?;
                patches.push(((r.range.start - address) as usize, offset..end));
                if let Some(prev) = buffers.last_mut()
                    && prev.pool.serial == r.pool.serial
                    && prev.range.end == r.range.start
                {
                    prev.range.end = r.range.end;
                } else {
                    buffers.push(r.clone());
                }
                offset = end;
            }
            pages.push(PendingPage {
                address,
                generation,
                submission,
                patches,
            });
        }
        if pages.is_empty() {
            return Ok(None);
        }
        let spans = buffers
            .into_iter()
            .map(|r| r.pool.cpu_slice(r.range.start, r.size()))
            .collect::<Result<Vec<_>, _>>()?;
        self.prepare_texel_read(device, &spans, None)?;
        let mut sources = spans
            .into_iter()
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
        let snapshot = match (&pages[..], &sources[..]) {
            ([page], [nvn::ReadResource::Buffer(source)]) => {
                self.aliases.observe_raw(source, page.submission)
            }
            _ => None,
        };
        let producer_copy = snapshot.is_some();
        let readback = match snapshot {
            Some(read) => read,
            None => device.begin_read_resources(&sources).map_err(fault)?,
        };
        if platform::frame_trace::event_enabled("nvn_cpu_readback") {
            platform::frame_trace::event(
                "nvn_cpu_readback",
                format_args!(
                    "first_page={} first_patch={:?} pages={} sources={} raw_bytes={raw_bytes} image_bytes={} newest_producer={} producer_copy={producer_copy}",
                    pages[0].address,
                    pages[0].patches.first().map(|(at, r)| (*at, r.len())),
                    pages.len(),
                    sources.len(),
                    native_offset - raw_bytes,
                    pages.iter().map(|p| p.submission).max().unwrap()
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
