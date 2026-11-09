//! Shader-service boundary.
//!
//! Callers submit an NVN program and the translator's answers, then read cache
//! identities and reflection. Numbers follow `runtime/gfx.h`. A translation
//! request is executed by `totk_xlate --serve`. Ampere lowering stays in
//! `nvn2_lower` and Eglantine; this crate does not contain that lowerer or
//! stored shader inputs.

#![forbid(unsafe_code)]

mod identity;
mod lowerer;
mod reflect;
mod request;
mod service;
mod sha256;
mod types;

pub use service::{AsyncLookup, ServiceCounts, ServiceError, ServicePaths, ShaderService};
pub use types::{
    AnswerError, Answers, C0_ROOT_TABLES, C0_ROOT_WORDS, C0Layout, CONTROL_BYTES, CacheKey,
    FRAG_OUT_SLOTS, GEOMETRY_PASSTHROUGH_VERSION, GEOMETRY_VERSION, GeometryContract,
    GeometryInput, GeometryOutput, HostCaps, InputId, IoSlot, LOCATION_SLOTS, Locations, MeshInfo,
    Resource, ResourceKind, SSBO_GUARDED, SSBO_WRITTEN, STORAGE_CANDIDATES_MAX,
    STORAGE_CANDIDATES_VERSION, STORAGE_POINTER_DEPTH, SampleClass, ScalarType, ShaderRequest,
    Stage, SubgroupSizes, TEX_SAMPLE_SINT, TEX_SAMPLE_UINT, TEX_SHAPE_MASK, TEX_SLOTS,
    TextureAnswer, TextureShape, TranslatedShader, WordOp,
};
