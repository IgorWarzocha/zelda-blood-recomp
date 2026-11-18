//! Transfer unpublished native bytes without acknowledging CPU stores.
use super::*;

pub(in crate::native::replay) enum OrderedTextureRead {
    NoWriter,
    PaddingOnly,
    Native { frozen_writer: bool },
}

impl Shadow {
    /// A device reader borrows the native version; it does not take or
    /// complete a publication. Select and protect the sealed writers under
    /// one lock so a completion cannot retire them before the body prologue.
    pub(in crate::native::replay) fn ordered_texture_read(
        &self,
        offset: u64,
        size: u64,
        texels: &[Range<usize>],
        scope: &InputScope,
    ) -> Result<OrderedTextureRead, Error> {
        let range = self.range(offset, size)?;
        if self.span.cpu_address.is_some()
            || texels
                .iter()
                .any(|r| r.end > range.len() || r.start >= r.end)
            || texels.windows(2).any(|r| r[0].end > r[1].start)
        {
            return Err(Error::Argument.context("ordered device texture source footprint"));
        }
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let State {
            writers,
            writer_index,
            queued_inputs,
            ..
        } = &mut *state;
        let mut selected = false;
        let mut frozen_writer = false;
        let mut has_writer = false;
        let mut protection = Vec::new();
        for writer in writer_index.overlapping(writers, range.clone()) {
            has_writer = true;
            selected |= intersects_texels(&range, texels, &writer.range);
            frozen_writer |= writer.publication.is_some();
            if writer.sealed || writer.submitted {
                protection
                    .push(range.start.max(writer.range.start)..range.end.min(writer.range.end));
            }
        }
        if !selected {
            return Ok(if has_writer {
                OrderedTextureRead::PaddingOnly
            } else {
                OrderedTextureRead::NoWriter
            });
        }
        union(&mut protection);
        queued_inputs.protect(scope, &protection)?;
        Ok(OrderedTextureRead::Native { frozen_writer })
    }

    pub(in crate::native::replay) fn transferable(
        &self,
        offset: u64,
        size: u64,
        texels: &[Range<usize>],
    ) -> Result<bool, Error> {
        let range = self.range(offset, size)?;
        // Immutable texture coverage is relative to this admitted interval;
        // querying live writers needs no allocation of projected copies.
        if texels
            .iter()
            .any(|r| r.end > range.len() || r.start >= r.end)
            || texels.windows(2).any(|r| r[0].end > r[1].start)
        {
            return Err(Error::Argument);
        }
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        if state
            .publications
            .values()
            .any(|p| p.range.start < range.end && range.start < p.range.end)
        {
            return Ok(false);
        }
        // A backing can retain many unrelated writers. Use its existing
        // geometry index, then inspect original publication and texel facts.
        let State {
            writers,
            writer_index,
            ..
        } = &mut *state;
        let mut writers = writer_index.overlapping(writers, range.clone()).peekable();
        if writers.peek().is_none() {
            return Ok(false);
        }
        // An allocation may retain GPU writers in padding after every texel
        // was transferred. Importing on those writers would dirty the image
        // again on each replay without consuming any new image bytes.
        if !writers.any(|writer| intersects_texels(&range, texels, &writer.range)) {
            static PADDING: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let count = PADDING.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            if count.is_power_of_two() {
                eprintln!(
                    "nvn: buffer-to-image padding-only writers skipped={count} pool={} offset={offset} bytes={size} texel_ranges={}; original buffer writers retained, no image generation created",
                    self.span.serial,
                    texels.len()
                );
            }
            return Ok(false);
        }
        drop(writers);
        if let BackingLease::Guest { memory, .. } = &self.backing {
            let mut memory = memory.lock().map_err(|_| Error::Argument)?;
            // Baselines are page keyed, including a possible short leading
            // page. Include the start's page without walking unrelated pages.
            for (_, baseline) in state.pages.range(self.page_start(range.start)..range.end) {
                if let Some(proof) = &baseline.ownership_proof
                    && !memory
                        .cpu_write_unchanged(proof)
                        .map_err(|_| Error::Argument)?
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    pub(in crate::native::replay) fn relinquish_ranges(
        &self,
        ranges: &[Range<usize>],
    ) -> Result<(), Error> {
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        // Texture coverage is normally sorted and disjoint. Keep arbitrary-cut
        // callers unchanged, but do not rescan every texel cut for each writer.
        let ordered = ranges.len() > 1
            && ranges.iter().all(|range| range.start < range.end)
            && ranges.windows(2).all(|pair| pair[0].end <= pair[1].start);
        let mut possible = 0u64;
        let mut selected = 0u64;
        let mut writers = Vec::new();
        let mut transferred = Vec::new();
        for writer in std::mem::take(&mut state.writers) {
            if writer.publication.is_some() {
                writers.push(writer);
                continue;
            }
            possible = possible.saturating_add(ranges.len() as u64);
            let cuts = if ordered {
                let first = ranges.partition_point(|cut| cut.end <= writer.range.start);
                let suffix = &ranges[first..];
                let count = suffix.partition_point(|cut| cut.start < writer.range.end);
                &suffix[..count]
            } else {
                ranges
            };
            selected = selected.saturating_add(cuts.len() as u64);
            for cut in cuts {
                let lo = cut.start.max(writer.range.start);
                let hi = cut.end.min(writer.range.end);
                if lo < hi {
                    transferred.push(lo..hi);
                }
            }
            for range in super::publication::uncovered(writer.range.clone(), ranges) {
                writers.push(Writer {
                    range,
                    ..writer.clone()
                });
            }
        }
        state.writers = writers;
        state.writer_index.invalidate();
        Self::remove_input_ranges(&mut state, ranges);
        // The transfer reads this native version in the body. A later CPU
        // prologue must not overwrite it after its old writer was retired.
        state.gpu_inputs.extend(transferred);
        drop(state);
        if ordered {
            observe_transfer_cuts(ranges.len(), possible, selected);
        }
        Ok(())
    }
}

fn intersects_texels(range: &Range<usize>, texels: &[Range<usize>], writer: &Range<usize>) -> bool {
    let first = texels.partition_point(|r| r.end + range.start <= writer.start);
    texels
        .get(first)
        .is_some_and(|r| r.start + range.start < writer.end)
}

fn observe_transfer_cuts(cuts: usize, possible: u64, selected: u64) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static CALLS: AtomicU64 = AtomicU64::new(0);
    static POSSIBLE: AtomicU64 = AtomicU64::new(0);
    static SELECTED: AtomicU64 = AtomicU64::new(0);
    static MAX_CUTS: AtomicU64 = AtomicU64::new(0);
    POSSIBLE.fetch_add(possible, Relaxed);
    SELECTED.fetch_add(selected, Relaxed);
    MAX_CUTS.fetch_max(cuts as u64, Relaxed);
    let calls = CALLS.fetch_add(1, Relaxed) + 1;
    if calls.is_power_of_two() {
        eprintln!(
            "nvn: image writer transfer cuts calls={calls} all_cut_pairs={} selected_cut_pairs={} max_cuts={}; exact original intersections, writer order and body-read protection retained; counts are intersection-loop candidates, not timing or completion",
            POSSIBLE.load(Relaxed),
            SELECTED.load(Relaxed),
            MAX_CUTS.load(Relaxed),
        );
    }
}
