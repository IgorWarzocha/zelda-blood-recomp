//! In-process shader service.
//!
//! `get` validates the program, builds the cache identity, and returns a cached
//! shader or asks `totk_xlate --serve` to translate it.

mod api;
mod archive;
pub mod benchmark;
mod error;
mod fail;
mod input;
mod lookup;
mod manifest;
mod migration;
mod pair;
mod preparation;
mod prewarm;
mod rebase;
mod resolve;
mod state;
mod translate;
mod variants;

pub use api::ShaderService;
pub use archive::{ArchivePreparation, ArchivePreparationStats, ArchiveSourceArtifact};
pub use error::{AsyncLookup, ServiceCounts, ServiceError, ServicePaths};
