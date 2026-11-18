//! Immutable allocation identity is independent of guest input authority.
use std::{
    ops::Range,
    sync::{Arc, Weak},
};

#[derive(Clone, Copy)]
pub(in crate::native::replay::readonly_storage) enum Bytes<'a> {
    Capture(&'a Arc<Vec<u8>>),
    Host(&'a Arc<[u8]>),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Identity {
    Capture(usize, usize, usize),
    Host(usize, usize, usize),
}

pub(super) enum Allocation {
    Capture { _owner: Weak<Vec<u8>> },
    Host { _owner: Weak<[u8]> },
}

impl<'a> Bytes<'a> {
    pub(super) fn bytes(self) -> &'a [u8] {
        match self {
            Self::Capture(bytes) => bytes,
            Self::Host(bytes) => bytes,
        }
    }

    pub(super) fn identity(self, offset: usize, len: usize) -> Identity {
        match self {
            Self::Capture(bytes) => Identity::Capture(Arc::as_ptr(bytes) as usize, offset, len),
            Self::Host(bytes) => {
                Identity::Host(Arc::as_ptr(bytes).cast::<u8>() as usize, offset, len)
            }
        }
    }

    pub(super) fn allocation(self) -> Allocation {
        match self {
            Self::Capture(bytes) => Allocation::Capture {
                _owner: Arc::downgrade(bytes),
            },
            Self::Host(bytes) => Allocation::Host {
                _owner: Arc::downgrade(bytes),
            },
        }
    }

    pub(super) fn retain(self, range: Range<usize>) -> Arc<[u8]> {
        if let Self::Host(bytes) = self
            && range.start == 0
            && range.end == bytes.len()
        {
            return bytes.clone();
        }
        Arc::from(&self.bytes()[range])
    }

    pub(super) fn host(self) -> bool {
        matches!(self, Self::Host(_))
    }
}

impl<'a> From<&'a Arc<Vec<u8>>> for Bytes<'a> {
    fn from(bytes: &'a Arc<Vec<u8>>) -> Self {
        Self::Capture(bytes)
    }
}
