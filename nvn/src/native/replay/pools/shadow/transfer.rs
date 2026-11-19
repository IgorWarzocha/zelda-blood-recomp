//! Transfer unpublished native bytes without acknowledging CPU stores.
use super::*;
use writer_ledger::Plane;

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
        texels: &crate::native::replay::textures::Texels,
        scope: &InputScope,
    ) -> Result<OrderedTextureRead, Error> {
        let range = self.range(offset, size)?;
        if self.span.cpu_address.is_some() || !texels.fits(range.len()) {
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
        let owned = writers.authority.ranges(Plane::Owned).crossing(&range);
        let selected = owned.iter().any(|r| intersects_texels(&range, texels, r));
        if !selected {
            return Ok(if !owned.is_empty() {
                OrderedTextureRead::PaddingOnly
            } else {
                OrderedTextureRead::NoWriter
            });
        }
        let frozen_writer = writers.authority.ranges(Plane::Frozen).overlaps(&range);
        let protection = writers.authority.ranges(Plane::Protected).crossing(&range);
        queued_inputs.protect_ranges(
            scope,
            protection
                .iter()
                .map(|r| r.start.max(range.start)..r.end.min(range.end)),
        )?;
        Ok(OrderedTextureRead::Native { frozen_writer })
    }

    pub(in crate::native::replay) fn transferable(
        &self,
        offset: u64,
        size: u64,
        texels: &crate::native::replay::textures::Texels,
    ) -> Result<bool, Error> {
        let range = self.range(offset, size)?;
        // Immutable texture coverage is relative to this admitted interval;
        // querying live writers needs no allocation of projected copies.
        if !texels.fits(range.len()) {
            return Err(Error::Argument);
        }
        let state = self.state.lock().map_err(|_| Error::Argument)?;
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
        let owned = state
            .writers
            .authority
            .ranges(Plane::Owned)
            .crossing(&range);
        if owned.is_empty() {
            return Ok(false);
        }
        // An allocation may retain GPU writers in padding after every texel
        // was transferred. Importing on those writers would dirty the image
        // again on each replay without consuming any new image bytes.
        if !owned.iter().any(|r| intersects_texels(&range, texels, r)) {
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
