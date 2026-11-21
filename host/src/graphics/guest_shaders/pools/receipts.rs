//! Exact material rows retain slot receipts; incomplete selections retain the
//! directory membership they may need on a later launch.
use super::super::descriptors::{Descriptors, consumes_sampler};
use super::*;
use std::collections::BTreeSet;

impl Pools<'_> {
    pub(in crate::graphics::guest_shaders) fn selection_witnesses(
        &self,
        analysis: &n::Analysis,
        words: &[Option<u32>],
        selected: &Descriptors<CheckedView>,
        directories: &[Option<DescriptorWitness>; 2],
    ) -> Result<Vec<DescriptorWitness>, BootFault> {
        Ok(self
            .exact_witnesses(analysis, words, selected)?
            .unwrap_or_else(|| directories.iter().flatten().cloned().collect()))
    }

    fn exact_witnesses(
        &self,
        analysis: &n::Analysis,
        words: &[Option<u32>],
        selected: &Descriptors<CheckedView>,
    ) -> Result<Option<Vec<DescriptorWitness>>, BootFault> {
        if analysis.images.len() != words.len() {
            return Ok(None);
        }
        let mut images = BTreeSet::new();
        let mut samplers = BTreeSet::new();
        for (&usage, &word) in analysis.images.iter().zip(words) {
            let Some(word) = word else { return Ok(None) };
            let image = word & ((1 << 20) - 1);
            let Some(group) = selected.images.iter().find(|group| {
                !group.null
                    && group.declaration.instructions.contains(&usage.instruction)
                    && matches!(group.elements.get(&image), Some((CheckedView::Image(_), _)))
            }) else {
                // A missing, incompatible or null candidate can become a new
                // member after registration. Do not retain a false absence.
                return Ok(None);
            };
            images.insert(image);
            if group.declaration.shape != n::ImageShape::Buffer && consumes_sampler(usage) {
                let sampler = word >> 20;
                if !selected
                    .samplers
                    .as_ref()
                    .is_some_and(|(_, rows)| rows.entries.contains_key(&sampler))
                {
                    return Ok(None);
                }
                samplers.insert(sampler);
            }
        }
        let mut witnesses = Vec::with_capacity(images.len() + samplers.len());
        for (pool, slots) in [(self.textures, images), (self.samplers, samplers)] {
            for slot in slots {
                let Some(pool) = pool else { return Ok(None) };
                let Some(witness) = self.resources.descriptor_slot_witness(pool, slot)? else {
                    return Ok(None);
                };
                witnesses.push(witness);
            }
        }
        Ok(Some(witnesses))
    }
}
