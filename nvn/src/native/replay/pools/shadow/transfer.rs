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
            queued_inputs,
            ..
        } = &mut *state;
        let mut selected = false;
        let mut frozen_writer = false;
        let mut has_writer = false;
        let mut protection = Vec::new();
        writers.visit_overlapping(range.clone(), |writer| {
            has_writer = true;
            selected |= intersects_texels(&range, texels, &writer.range);
            frozen_writer |= writer.publication.is_some();
            if writer.sealed || writer.submitted {
                protection
                    .push(range.start.max(writer.range.start)..range.end.min(writer.range.end));
            }
        });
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
        let State { writers, .. } = &mut *state;
        let mut has_writer = false;
        let mut selected = false;
        writers.visit_overlapping(range.clone(), |writer| {
            has_writer = true;
            selected |= intersects_texels(&range, texels, &writer.range);
        });
        if !has_writer {
            return Ok(false);
        }
        // An allocation may retain GPU writers in padding after every texel
        // was transferred. Importing on those writers would dirty the image
        // again on each replay without consuming any new image bytes.
        if !selected {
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
        let transferred = state.writers.relinquish(ranges)?;
        Self::remove_input_ranges(&mut state, ranges);
        // The transfer reads this native version in the body. A later CPU
        // prologue must not overwrite it after its old writer was retired.
        state.gpu_inputs.extend(transferred);
        Ok(())
    }
}

fn intersects_texels(range: &Range<usize>, texels: &[Range<usize>], writer: &Range<usize>) -> bool {
    let first = texels.partition_point(|r| r.end + range.start <= writer.start);
    texels
        .get(first)
        .is_some_and(|r| r.start + range.start < writer.end)
}
