//! Image readback ownership shared by recording and completion.
use super::*;
use crate::native::replay::comparison::Comparison;
mod complete;
mod progress;
mod publication;
mod record;
pub(super) use record::write_specs;
mod tiled;
pub(super) use progress::CanonicalProgress;

/// A single native aspect whose buffer-copy bytes already have guest texel
/// packing. Combined depth/stencil still needs plane joining, and converted
/// depth/RGB/ASTC still needs its ordinary storage conversion.
pub(super) fn raw_tiled_aspect(
    description: layout::TexDesc,
    info: layout::FormatInfo,
) -> Option<v::ImageAspectFlags> {
    if info.expand_rgb
        || info.conversion != layout::Conversion::None
        || (0x79..=0x94).contains(&description.format)
    {
        return None;
    }
    match (info.depth, info.stencil, info.format) {
        (false, false, _) => Some(v::ImageAspectFlags::COLOR),
        (true, false, v::Format::D16_UNORM | v::Format::D32_SFLOAT) => {
            Some(v::ImageAspectFlags::DEPTH)
        }
        (false, true, v::Format::S8_UINT) => Some(v::ImageAspectFlags::STENCIL),
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct Canonical {
    // GPU-image baseline: independent CPU bytes are preserved in memory, not
    // absorbed here before a real source upload can refresh their GPU image.
    pub bytes: Comparison,
    pub(super) image_generation: u64,
    pub(super) inherited: Option<InheritedCanonical>,
    equal_capture: std::sync::Weak<Vec<u8>>,
}

pub(super) struct InheritedCanonical {
    pub bytes: Comparison,
    pub proof: Option<std::sync::Arc<::memory::CpuWriteStamp>>,
}

impl Canonical {
    pub(in crate::native::replay::textures) fn same_capture(
        &mut self,
        bytes: &std::sync::Arc<Vec<u8>>,
    ) -> bool {
        if self.bytes.same_flat(bytes)
            || self
                .equal_capture
                .upgrade()
                .is_some_and(|old| std::sync::Arc::ptr_eq(&old, bytes))
        {
            return true;
        }
        if self.bytes.len() != bytes.len() || self.bytes.as_slice() != bytes.as_slice() {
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
        self.bytes = bytes.into();
        self.image_generation = image_generation;
        self.inherited = None;
        self.equal_capture = Default::default();
    }

    pub(in crate::native::replay::textures) fn replace_transferred(
        &mut self,
        canonical: Comparison,
        gpu: Comparison,
        image_generation: u64,
        proof: Option<::memory::CpuWriteStamp>,
    ) {
        self.bytes = gpu;
        self.image_generation = image_generation;
        self.equal_capture = Default::default();
        self.inherited = Some(InheritedCanonical {
            bytes: canonical,
            proof: proof.map(std::sync::Arc::new),
        });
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
    definition: std::sync::Arc<crate::native::texture::Texture>,
    info: layout::FormatInfo,
    raw_format: v::Format,
    subresources: std::collections::BTreeSet<(u32, u32)>,
    sample_planes: Vec<(u32, v::ImageAspectFlags, g::SamplePlaneLayout)>,
    storage: u64,
    backing: std::sync::Arc<[crate::native::virtual_pool::Span]>,
    serial: u64,
    gpu: u64,
    retained_bytes: u64,
    world: Option<crate::native::replay::audit::WorldReadback>,
}

impl<T> Writeback<T> {
    pub(in crate::native::replay) fn publication_spans(
        &self,
    ) -> &[crate::native::virtual_pool::Span] {
        // CanonicalProgress orders this image's generations even for disjoint
        // texels. This is a publication dependency envelope, not byte ownership
        // or permission to overwrite the padding in written_ranges.
        &self.backing
    }
}
