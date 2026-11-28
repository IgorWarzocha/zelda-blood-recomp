//! Failure of module placement.

use std::fmt;

use crate::layout::{LayoutError, ModuleName};

/// Why [`crate::place_modules`] did not return bases.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaceError {
    /// Data-segment end plus bss overflowed, or the 4 KiB round did.
    Size(ModuleName),
    /// [`crate::layout::place`] rejected the sizes.
    Layout(LayoutError),
}

impl fmt::Display for PlaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PlaceError::Size(name) => write!(f, "image size overflowed for {}", name.as_str()),
            PlaceError::Layout(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for PlaceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            PlaceError::Layout(err) => Some(err),
            PlaceError::Size(_) => None,
        }
    }
}
