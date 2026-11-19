//! Preserve the original immutable C0 owner until a fault is formatted.
use super::NativeContext;
use std::{fmt, sync::Arc};

pub(super) enum DriverWords {
    Owned(Vec<u32>),
    Shared(Arc<[u8]>),
}

impl Default for DriverWords {
    fn default() -> Self {
        Self::Owned(Vec::new())
    }
}

fn words(bytes: &[u8]) -> impl Iterator<Item = u32> + '_ {
    bytes
        .get(16..bytes.len().min(0x1000))
        .unwrap_or_default()
        .chunks_exact(4)
        .map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
}

impl fmt::Debug for DriverWords {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Owned(words) => fmt::Debug::fmt(words, f),
            Self::Shared(bytes) => f.debug_list().entries(words(bytes)).finish(),
        }
    }
}

impl NativeContext {
    pub(in crate::native::replay) fn driver_owner(&mut self, bytes: Arc<[u8]>) {
        if let Some(evidence) = &mut self.evidence {
            evidence.omitted_driver_bytes = bytes.len().saturating_sub(0x1000);
            evidence.driver_words_from_byte_16 = DriverWords::Shared(bytes);
        }
    }

    // Fork overlays own a private arena, so keep its exact original copy.
    pub(in crate::native::replay) fn driver(&mut self, bytes: &[u8]) {
        if let Some(evidence) = &mut self.evidence {
            evidence.driver_words_from_byte_16 = DriverWords::Owned(words(bytes).collect());
            evidence.omitted_driver_bytes = bytes.len().saturating_sub(0x1000);
        }
    }
}
