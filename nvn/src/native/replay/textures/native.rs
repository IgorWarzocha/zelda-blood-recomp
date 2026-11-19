//! One native allocation and its original source and residency owners.
use super::*;

pub(in crate::native::replay) struct Texture {
    pub(in crate::native::replay::textures) definition:
        std::sync::Arc<crate::native::texture::Texture>,
    pub(in crate::native::replay) id: u64,
    pub(in crate::native::replay) native_format: v::Format,
    pub(in crate::native::replay) allocation_bytes: u64,
    pub(in crate::native::replay) canonical_bytes: u64,
    pub(in crate::native::replay::textures) shadow:
        std::sync::Arc<std::sync::Mutex<readback::Canonical>>,
    pub(in crate::native::replay::textures) progress: std::sync::Arc<readback::CanonicalProgress>,
    pub(in crate::native::replay::textures) coverage:
        HashMap<(u32, u32, u32, u32), std::sync::Arc<[std::ops::Range<usize>]>>,
    pub(in crate::native::replay::textures) full_coverage:
        Option<std::sync::Arc<[std::ops::Range<usize>]>>,
    pub(in crate::native::replay) views: HashMap<view::Key, view::View>,
    pub(in crate::native::replay) recorded_writer:
        Option<std::sync::Arc<crate::native::provenance::ImageProducer>>,
    pub(in crate::native::replay::textures) resident: Option<resident::Resident>,
    pub(in crate::native::replay::textures) source: Option<source::Proof>,
    pub(in crate::native::replay::textures) gpu_source: Option<source::gpu::Proof>,
    pub(in crate::native::replay::textures) image_generation: u64,
}

impl Texture {
    pub(in crate::native::replay) fn generation(&self) -> u64 {
        self.image_generation
    }

    pub(in crate::native::replay::textures) fn next_image_generation(
        &mut self,
    ) -> Result<u64, Error> {
        self.gpu_source = None;
        self.image_generation = self
            .image_generation
            .checked_add(1)
            .ok_or(Error::Argument)?;
        Ok(self.image_generation)
    }
}
