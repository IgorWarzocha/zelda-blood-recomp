//! Image readback ownership shared by recording and completion.
use super::*;
mod complete;
mod progress;
mod record;
mod tiled;
pub(super) use progress::CanonicalProgress;

#[derive(Default)]
pub(super) struct Canonical {
    // GPU-image baseline: independent CPU bytes are preserved in memory, not
    // absorbed here before a real source upload can refresh their GPU image.
    pub bytes: Vec<u8>,
    /// PR77 experiment: keep the GPU image until a readback publishes.
    /// Deliberately unversioned for this reversible real-game trial.
    pub gpu_rendered: bool,
}

pub(in crate::native) enum RecordedTicket {
    Linear(g::RecordedTextureReadback),
    Tiled(vk::RecordedBufferReadback),
}
pub(in crate::native) enum Ticket {
    Linear(g::TextureReadbackTicket),
    Tiled(vk::BufferReadbackTicket),
}
pub(in crate::native) type ImageWriteback = Writeback<Ticket>;
pub(in crate::native) type RecordedImageWriteback = Writeback<RecordedTicket>;
pub(in crate::native) struct Writeback<T> {
    _texture_lease: crate::texture_lifetime::Leases,
    ticket: T,
    shadow: std::sync::Arc<std::sync::Mutex<Canonical>>,
    progress: std::sync::Arc<CanonicalProgress>,
    generation: u64,
    written_ranges: std::sync::Arc<[std::ops::Range<usize>]>,
    description: layout::TexDesc,
    info: layout::FormatInfo,
    raw_format: v::Format,
    subresources: std::collections::BTreeSet<(u32, u32)>,
    storage: u64,
    serial: u64,
    gpu: u64,
    retained_bytes: u64,
    world: Option<crate::native::replay::audit::WorldReadback>,
}
