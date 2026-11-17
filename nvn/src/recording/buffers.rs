//! One effective binding extent for queued capture and every replay path.
use crate::record::{BindBuffer, BufferRange};

#[derive(Clone, Copy)]
pub(crate) struct BufferBinding {
    pub storage: bool,
    pub stage: usize,
    pub slot: usize,
    pub range: BufferRange,
}

pub(crate) fn buffer_binding(binding: &BindBuffer, storage: bool) -> Option<BufferBinding> {
    let stage = usize::try_from(binding.stage).ok().filter(|&s| s < 8)?;
    let slot = usize::try_from(binding.index)
        .ok()
        .filter(|&s| s < if storage { 16 } else { 18 })?;
    let size = if storage {
        binding.size
    } else {
        // The SDK writes uniform extents in 256-byte units for graphics and
        // compute. Keep the API arguments in BindBuffer; capture the real tail
        // through the same effective range that the native bank will consume.
        let size = binding.size.checked_add(255)? & !255;
        // Match the advertised uniform-buffer limit, without wrapping a large
        // argument or clipping an unavailable tail into successful authority.
        if size > 65536 {
            return None;
        }
        binding.address.value().checked_add(size)?;
        size
    };
    Some(BufferBinding {
        storage,
        stage,
        slot,
        range: BufferRange {
            address: binding.address,
            size,
        },
    })
}
