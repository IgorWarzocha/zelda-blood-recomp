//! Immutable source slices keep publication envelopes shared across captures.
use std::sync::Arc;

#[derive(Clone)]
pub(super) struct SourceSlice {
    pub bytes: Arc<Vec<u8>>,
    pub offset: usize,
    pub size: usize,
}

impl SourceSlice {
    pub fn whole(bytes: Arc<Vec<u8>>) -> Self {
        Self {
            size: bytes.len(),
            bytes,
            offset: 0,
        }
    }
}

impl std::ops::Deref for SourceSlice {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.bytes[self.offset..self.offset + self.size]
    }
}
