//! Image readback ownership shared by recording and completion.
use super::*;
mod complete;
mod progress;
mod record;
pub(super) use record::write_specs;
mod tiled;
pub(super) use progress::CanonicalProgress;

#[derive(Default)]
pub(super) struct Canonical {
    // GPU-image baseline: independent CPU bytes are preserved in memory, not
    // absorbed here before a real source upload can refresh their GPU image.
    pub bytes: std::sync::Arc<Vec<u8>>,
    pub(super) image_generation: u64,
    equal_capture: std::sync::Weak<Vec<u8>>,
}

impl Canonical {
    pub(in crate::native::replay::textures) fn same_capture(
        &mut self,
        bytes: &std::sync::Arc<Vec<u8>>,
    ) -> bool {
        if std::sync::Arc::ptr_eq(&self.bytes, bytes)
            || self
                .equal_capture
                .upgrade()
                .is_some_and(|old| std::sync::Arc::ptr_eq(&old, bytes))
        {
            return true;
        }
        if self.bytes.as_slice() != bytes.as_slice() {
            return false;
        }
        self.equal_capture = std::sync::Arc::downgrade(bytes);
        true
    }
    pub(in crate::native::replay::textures) fn replace(
        &mut self,
        bytes: std::sync::Arc<Vec<u8>>,
        image_generation: u64,
    ) {
        self.bytes = bytes;
        self.image_generation = image_generation;
        self.equal_capture = Default::default();
    }
}

pub(in crate::native) enum RecordedTicket {
    Linear(g::RecordedTextureReadback),
    Tiled(vk::RecordedBufferReadback),
    Samples(vk::RecordedBufferReadback),
}
pub(in crate::native) enum Ticket {
    Linear(g::TextureReadbackTicket),
    Tiled(vk::BufferReadbackTicket),
    Samples(vk::BufferReadbackTicket),
}
pub(in crate::native) type ImageWriteback = Writeback<Ticket>;
pub(in crate::native) type RecordedImageWriteback = Writeback<RecordedTicket>;
pub(in crate::native) struct Writeback<T> {
    _texture_lease: crate::texture_lifetime::Leases,
    ticket: T,
    shadow: std::sync::Arc<std::sync::Mutex<Canonical>>,
    progress: std::sync::Arc<CanonicalProgress>,
    generation: u64,
    image_generation: u64,
    written_ranges: std::sync::Arc<[std::ops::Range<usize>]>,
    description: layout::TexDesc,
    info: layout::FormatInfo,
    raw_format: v::Format,
    subresources: std::collections::BTreeSet<(u32, u32)>,
    sample_planes: Vec<(u32, v::ImageAspectFlags, g::SamplePlaneLayout)>,
    storage: u64,
    serial: u64,
    gpu: u64,
    retained_bytes: u64,
    world: Option<crate::native::replay::audit::WorldReadback>,
}

impl ImageWriteback {
    pub(in crate::native) fn cpu_publication_ranges(
        &self,
        runtime: &Runtime,
    ) -> Result<Vec<(u64, u64)>, Error> {
        let mut ranges = Vec::new();
        // CanonicalProgress orders this image's generations even for disjoint
        // texels. This is a publication dependency envelope, not byte ownership
        // or permission to overwrite the padding in written_ranges.
        let size = layout::layout(&self.description)
            .map_err(texture_error)?
            .size;
        for span in runtime.gpu_spans(self.storage, size)? {
            if let Some(base) = span.cpu_address {
                ranges.push((base, base.checked_add(span.size).ok_or(Error::Argument)?));
            }
        }
        Ok(ranges)
    }
}
