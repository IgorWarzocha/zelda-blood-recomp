//! Directory headers and physical descriptors share this exact live plan.
use super::*;

impl Plan {
    pub(super) fn finish_directory_groups(&mut self) -> Result<(), Error> {
        if !self.runtime_sampled_images {
            return Ok(());
        }
        if self.specializations.len() != self.entries.len() || self.samplers.len() > 1 {
            return Err(Error::Argument.context("runtime image directory group shape"));
        }
        let mut counts = Vec::with_capacity(self.specializations.len() + self.samplers.len());
        for (spec, entries) in self.specializations.iter().zip(&self.entries) {
            let count = u32::try_from(entries.len()).map_err(|_| Error::Argument)?;
            if count != spec.count {
                return Err(Error::Argument.context("runtime image descriptor occupancy"));
            }
            counts.push((spec.binding, count));
        }
        if let Some(sampler) = self.samplers.first() {
            if sampler.count as usize != self.sampler_entries.len() {
                return Err(Error::Argument.context("runtime sampler descriptor occupancy"));
            }
            counts.push((sampler.binding, sampler.count));
        }
        counts.sort_unstable_by_key(|entry| entry.0);
        if counts.iter().any(|entry| entry.1 == 0)
            || counts.windows(2).any(|pair| pair[0].0 == pair[1].0)
        {
            return Err(Error::Argument.context("runtime image directory unique nonempty groups"));
        }
        let headers = u32::try_from(counts.len()).map_err(|_| Error::Argument)?;
        let total = u32::try_from(self.map.len())
            .map_err(|_| Error::Argument)?
            .checked_add(headers)
            .ok_or(Error::Argument)?;
        let mut first = headers;
        for (binding, count) in counts {
            let end = first.checked_add(count).ok_or(Error::Argument)?;
            self.groups.push(n::ImageMapGroup {
                binding,
                first,
                end,
                total,
            });
            first = end;
        }
        if first != total {
            return Err(Error::Argument.context("runtime image directory total"));
        }
        Ok(())
    }
}
