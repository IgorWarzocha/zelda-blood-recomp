//! Opt-in accounting of the original imported owners in an accepted body.
use crate::{Program, context::Context};
use std::collections::HashSet;

pub(super) fn accepted(ctx: &Context, batch: u64, programs: &[Program]) {
    const EVENT: &str = "nvn_dma_buf_storage_accepted";
    if ctx.renderer.graphics_storage_dma_buf().is_none()
        || !platform::frame_trace::event_enabled(EVENT)
    {
        return;
    }
    // This was already a diagnostic-only walk. Keep it behind that gate and
    // borrow actual physical owners rather than infer objects from BDA slices.
    // Import credits bound live buffers and allocations, including in-flight
    // old directories; repeated uses do not multiply their object counts.
    let mut slices = HashSet::new();
    let mut buffers = HashSet::new();
    let mut allocations = HashSet::new();
    let (mut uses, mut bytes, mut unique_bytes, mut allocation_bytes) = (0u64, 0u64, 0u64, 0u64);
    for range in programs.iter().flat_map(Program::imported_readonly_storage) {
        let span = &range.span;
        let buffer = &span.buffer;
        uses += 1;
        bytes += range.size();
        if slices.insert((buffer.handle, span.offset, range.size())) {
            unique_bytes += range.size();
        }
        buffers.insert(buffer.handle);
        if let Some(raw) = buffer.memory.imported_memory()
            && allocations.insert(raw)
        {
            allocation_bytes += buffer.memory.block_bytes();
        }
    }
    if uses != 0 {
        platform::frame_trace::event(
            EVENT,
            format_args!(
                "owner={} batch={batch} uses={uses} declared_bytes={bytes} unique_slices={} unique_bytes={unique_bytes} buffers={} memory_objects={} allocation_bytes={allocation_bytes}",
                ctx.renderer.trace_owner(),
                slices.len(),
                buffers.len(),
                allocations.len(),
            ),
        );
    }
}
