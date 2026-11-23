//! Only actual native operands nominate a first-use image transition or acquisition.
use crate::Surface;
use ash::vk;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct SeedImages(HashMap<vk::Image, Surface>);

impl SeedImages {
    pub fn add(&mut self, surface: &Surface) {
        if surface.pending_seed().is_some() {
            self.0
                .entry(surface.0.handle)
                .or_insert_with(|| surface.clone());
        }
    }

    pub fn finish(self) -> Vec<Surface> {
        self.0.into_values().collect()
    }

    pub fn lend(&self) -> Vec<Surface> {
        self.0.values().cloned().collect()
    }
}
