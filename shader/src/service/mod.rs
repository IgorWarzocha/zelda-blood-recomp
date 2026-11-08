//! In-process shader service.
//!
//! `get` validates the program, builds the cache identity, and returns a cached
//! shader or asks `totk_xlate --serve` to translate it.

mod api;
mod error;
mod fail;
mod input;
mod lookup;
mod pair;
mod resolve;
mod state;
mod translate;

pub use api::ShaderService;
pub use error::{AsyncLookup, ServiceCounts, ServiceError, ServicePaths};

#[cfg(test)]
mod tests;
