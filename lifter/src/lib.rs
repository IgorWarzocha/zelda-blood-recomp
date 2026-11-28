//! AArch64 native object compiler, runtime instruction helpers, and module placement.

#![deny(unsafe_code)]

mod bits;
mod error;
pub mod layout;
#[cfg(feature = "native")]
pub mod native;
mod place;
#[allow(unsafe_code)]
pub mod runtime;

pub use error::PlaceError;
pub use layout::{GuestAddr, LayoutEntry, LayoutError, ModuleLayout, ModuleName};
pub use place::{ModuleBytes, image_size, place_modules};
