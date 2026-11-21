//! One miss reason per request: the deepest existing lookup gate reached.
//! Counts explain retention without extra key scans or descriptor validation.
use super::{Entry, StageRequest};
use std::{fmt, sync::Arc};

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Miss {
    Source,
    Launch,
    Words,
    Directories,
    Ubo,
    Ssbo,
    Textures,
    Samplers,
    Images,
    Roots,
    Graphics,
    Descriptors,
    Pointers,
}

#[derive(Default)]
pub(super) struct Misses([u64; 13]);

impl Misses {
    pub(super) fn record(&mut self, reason: Miss) {
        self.0[reason as usize] += 1;
    }
}

impl fmt::Display for Misses {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [
            source,
            launch,
            words,
            directories,
            ubo,
            ssbo,
            textures,
            samplers,
            images,
            roots,
            graphics,
            descriptors,
            pointers,
        ] = self.0;
        write!(
            f,
            "recipe_miss_source={source} recipe_miss_launch={launch} recipe_miss_words={words} recipe_miss_directories={directories} recipe_miss_ubo={ubo} recipe_miss_ssbo={ssbo} recipe_miss_textures={textures} recipe_miss_samplers={samplers} recipe_miss_images={images} recipe_miss_roots={roots} recipe_miss_graphics={graphics} recipe_miss_descriptors={descriptors} recipe_miss_pointers={pointers}"
        )
    }
}

impl Entry {
    pub(super) fn key_miss(
        &self,
        input: &StageRequest<'_>,
        descriptor_pools: [u64; 2],
        ignored_ubo: &mut u64,
    ) -> Option<Miss> {
        if self.launch != input.launch {
            return Some(Miss::Launch);
        }
        if self.words != input.words {
            return Some(Miss::Words);
        }
        if self.descriptor_pools != descriptor_pools {
            return Some(Miss::Directories);
        }
        if let Some(miss) = self.bindings_miss(input.bindings, ignored_ubo) {
            return Some(miss);
        }
        (self.graphics.as_ref() != input.graphics).then_some(Miss::Graphics)
    }

    pub(super) fn bindings_miss(
        &self,
        bindings: &Arc<super::Bindings>,
        ignored_ubo: &mut u64,
    ) -> Option<Miss> {
        // Keep field order and identity shortcuts. UBO ranges outside the
        // produced Banks/global-bound footprint cannot affect this recipe.
        if !Arc::ptr_eq(&self.bindings, bindings) {
            if self.bindings.ubo != bindings.ubo {
                if !self
                    .bindings
                    .ubo
                    .selected_equal(&bindings.ubo, self.ubo_inputs)
                {
                    return Some(Miss::Ubo);
                }
                *ignored_ubo += 1;
            }
            if self.bindings.ssbo != bindings.ssbo {
                return Some(Miss::Ssbo);
            }
            if self.bindings.textures != bindings.textures {
                return Some(Miss::Textures);
            }
            if self.bindings.samplers != bindings.samplers {
                return Some(Miss::Samplers);
            }
            if self.bindings.images != bindings.images {
                return Some(Miss::Images);
            }
            if self.bindings.roots != bindings.roots {
                return Some(Miss::Roots);
            }
        }
        None
    }
}
