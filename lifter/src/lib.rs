//! Offline AArch64 native object compiler and module placement.

#![deny(unsafe_code)]

#[cfg(feature = "native")]
mod bits;
#[cfg(feature = "native")]
pub(crate) mod cpu_abi;
mod error;
pub mod layout;
#[cfg(feature = "native")]
pub mod native;
mod place;
#[cfg(feature = "native")]
pub(crate) mod runtime;

pub use error::PlaceError;
pub use layout::{GuestAddr, LayoutEntry, LayoutError, ModuleLayout, ModuleName};
pub use place::{ModuleBytes, image_size, place_modules};
