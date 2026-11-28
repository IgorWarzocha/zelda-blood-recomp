//! May-writes in one append-only, unsubmitted SDK issue prefix.
use super::{CpuWord, Resources, residency::Intervals};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(in crate::graphics) struct Writers {
    consumed: usize,
    raw: Intervals<()>,
    images: HashMap<u64, Intervals<()>>,
    seen_surfaces: HashSet<u64>,
    unknown: Vec<nvn::Surface>,
    unknown_epoch: u64,
}

impl Writers {
    pub(in crate::graphics) fn extend(
        &mut self,
        resources: &Resources,
        programs: &[nvn::Program],
    ) -> usize {
        let added = &programs[self.consumed..];
        self.consumed = programs.len();
        let epoch = resources.images.install_epoch();
        if self.unknown_epoch != epoch {
            self.unknown_epoch = epoch;
            for surface in std::mem::take(&mut self.unknown) {
                self.image(resources, &surface);
            }
        }
        for program in added {
            for range in program.raw_write_ranges() {
                self.raw.set(range, ());
            }
            for access in program.texture_writes() {
                if self.seen_surfaces.insert(access.surface.identity()) {
                    self.image(resources, &access.surface);
                }
            }
        }
        added.len()
    }

    fn image(&mut self, resources: &Resources, surface: &nvn::Surface) {
        // As in the original classifier, contiguous backing bounds are
        // conservative. Missing or fragmented mappings forbid a CPU preview.
        if let Ok(Some(image)) = resources.scene_image_key(surface) {
            self.images
                .entry(image.generation)
                .or_default()
                .set(image.offset..image.offset + image.size, ());
        } else {
            self.unknown.push(surface.clone());
        }
    }

    pub(super) fn image_overlap(&self, words: [CpuWord; 2]) -> bool {
        !self.unknown.is_empty()
            || words.into_iter().any(|word| {
                self.images
                    .get(&word.serial)
                    .is_some_and(|ranges| ranges.any_overlap(word.offset..word.offset + 8))
            })
    }

    pub(super) fn raw_overlap(&self, word: CpuWord) -> bool {
        self.raw.any_overlap(word.physical..word.physical + 8)
    }
}
