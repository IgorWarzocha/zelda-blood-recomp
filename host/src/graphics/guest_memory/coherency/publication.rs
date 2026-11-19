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
    scope: Range<u64>,
    codecs: Vec<(Range<usize>, Packing)>,
}

struct PageBytes {
    work: PendingPage,
    bytes: Vec<u8>,
    ranges: Vec<Range<usize>>,
}

pub(in crate::graphics) struct ReadyPage {
    pages: Vec<PageBytes>,
    scope: Range<u64>,
}

impl PagePublication {
    pub(in crate::graphics) fn finish(self) -> Result<ReadyPage, BootFault> {
        let packed = self.readback.finish().map_err(fault)?;
        let mut decoded = Vec::new();
        let packed = if self.codecs.iter().all(|(_, p)| p.direct()) {
            packed.as_slice()
        } else {
            decoded.extend_from_slice(&packed[..self.codecs[0].0.start]);
            for (native, packing) in self.codecs {
                packing.append(&packed[native], &mut decoded);
            }
            &decoded
        };
        let mut pages = Vec::with_capacity(self.pages.len());
        for work in self.pages {
            let mut bytes = vec![0; PAGE_SIZE as usize];
            let mut ranges = Vec::with_capacity(work.patches.len());
            for (offset, patch) in &work.patches {
                let range = *offset..*offset + patch.len();
                bytes[range.clone()].copy_from_slice(&packed[patch.clone()]);
                ranges.push(range);
            }
            merge(&mut ranges);
            pages.push(PageBytes {
                work,
                bytes,
                ranges,
            });
        }
        Ok(ReadyPage {
            pages,
            scope: self.scope,
        })
    }
}

impl Coherence {
    pub(super) fn begin_publication(
        &mut self,
        device: &mut nvn::Device,
        address: u64,
        size: u64,
    ) -> Result<Option<PagePublication>, BootFault> {
        if size == 0 {
            return Ok(None);
        }
        let first = address & !(PAGE_SIZE - 1);
        let end = add(address, size)?;
        let mut pages = Vec::new();
        let mut buffers: Vec<CpuSpan> = Vec::new();
        let mut offset = 0usize;
        for (&address, pending) in self.pending.range(first..end) {
            let mut patches = Vec::new();
            for r in &pending.ranges {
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
                generation: pending.generation,
                submission: pending.submission,
                patches,
            });
        }
        if pages.is_empty() {
            return Ok(None);
        }
        let mut sources = buffers
            .into_iter()
            .map(|r| {
                Ok(nvn::ReadResource::Buffer(
                    r.pool.cpu_slice(r.range.start, r.size())?,
                ))
            })
            .collect::<Result<Vec<_>, BootFault>>()?;
        let mut image_offsets = HashMap::<RegionKey, usize>::new();
        let mut native_offset = offset;
        let mut codecs = Vec::new();
        for page in &mut pages {
            for image in &self.pending[&page.address].images {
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
        let readback = device.begin_read_resources(&sources).map_err(fault)?;
        Ok(Some(PagePublication {
            pages,
            readback,
            scope: first..end,
            codecs,
        }))
    }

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
            let Some(row) = self.pending.get(&address) else {
                continue;
            };
            if row.generation != page.work.generation || row.submission != page.work.submission {
                complete = false;
                continue;
            }
            memory
                .canonical_write_ranges(GuestAddr::new(address), &page.bytes, &page.ranges)
                .map_err(mem)?;
            if !guard
                .release(address, PAGE_SIZE, row.generation)
                .map_err(fault)?
            {
                return Err(fault(("NVN CPU guard changed before publication", address)));
            }
            self.pending.remove(&address);
        }
        Ok(complete && self.pending.range(ready.scope).next().is_none())
    }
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
