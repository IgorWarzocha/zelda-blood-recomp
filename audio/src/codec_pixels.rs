//! Immutable picture ownership across worker, guest slot and unlocked readers.
use std::sync::Arc;

enum Storage {
    Owned(Vec<u8>),
    Mapped(crate::av1_ffmpeg::PublishedBuffer),
}

#[derive(Clone)]
pub struct Pixels(Arc<Storage>);

impl Pixels {
    pub fn as_slice(&self) -> &[u8] {
        match &*self.0 {
            Storage::Owned(bytes) => bytes,
            Storage::Mapped(lease) => lease.as_slice(),
        }
    }

    pub(crate) fn mapped(lease: crate::av1_ffmpeg::PublishedBuffer) -> Self {
        Self(Arc::new(Storage::Mapped(lease)))
    }
}

impl From<Vec<u8>> for Pixels {
    fn from(bytes: Vec<u8>) -> Self {
        Self(Arc::new(Storage::Owned(bytes)))
    }
}

impl std::ops::Deref for Pixels {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        self.as_slice()
    }
}

impl std::fmt::Debug for Pixels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pixels")
            .field("bytes", &self.len())
            .finish()
    }
}

impl PartialEq for Pixels {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.as_slice() == other.as_slice()
    }
}
impl Eq for Pixels {}
