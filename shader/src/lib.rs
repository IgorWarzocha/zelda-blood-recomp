//! Shader-service boundary.
//!
//! Callers submit an NVN program and the translator's answers, then read cache
//! identities and reflection. Numbers follow `runtime/gfx.h`. A translation
//! request is executed by `totk_xlate --serve`. Native Ampere lowering uses
//! the bundled Eglantine headers through this crate's small C++ adapter.
//! Neither compiler links the C game's host runtime.

#![deny(unsafe_code)]

pub mod ampere;
pub mod archive;
pub mod native;

mod identity;
mod lowerer;
mod reflect;
mod request;
mod service;
mod sha256;
mod types;

pub use service::benchmark;
pub use service::{
    ArchivePreparation, ArchivePreparationStats, ArchiveSourceArtifact, AsyncLookup, ServiceCounts,
    ServiceError, ServicePaths, ShaderService,
};
pub use types::{
    AnswerError, Answers, C0_ROOT_TABLES, C0_ROOT_WORDS, C0Layout, CONTROL_BYTES, CacheKey,
    FRAG_OUT_SLOTS, GEOMETRY_PASSTHROUGH_VERSION, GEOMETRY_VERSION, GeometryContract,
    GeometryInput, GeometryOutput, HostCaps, InputId, IoSlot, LOCATION_SLOTS, Locations, MeshInfo,
    Resource, ResourceKind, SSBO_FAULT_BUFFER, SSBO_GUARDED, SSBO_WRITTEN, STORAGE_CANDIDATES_MAX,
    STORAGE_CANDIDATES_VERSION, STORAGE_POINTER_DEPTH, SampleClass, ScalarType, ShaderRequest,
    Stage, SubgroupSizes, TEX_SAMPLE_SINT, TEX_SAMPLE_UINT, TEX_SHAPE_MASK, TEX_SLOTS,
    TextureAnswer, TextureShape, TranslatedShader, WordOp,
};
