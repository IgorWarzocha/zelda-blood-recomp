//! Shader-service boundary.
//!
//! Callers submit an NVN program and the translator's answers, then read cache
//! identities and reflection. Numbers follow `runtime/gfx.h`. Ampere lowering
//! stays in `nvn2_lower` and Eglantine. This crate does not contain the
//! translator or stored shader inputs.

mod service;
mod types;

pub use service::{AsyncLookup, ServiceCounts, ServiceError, ShaderService};
pub use types::{
    AnswerError, Answers, C0Layout, CacheKey, GeometryContract, GeometryInput, GeometryOutput,
    HostCaps, InputId, IoSlot, Locations, MeshInfo, Resource, ResourceKind, SampleClass,
    ScalarType, ShaderRequest, Stage, SubgroupSizes, TextureAnswer, TextureShape, TranslatedShader,
    WordOp, C0_ROOT_TABLES, C0_ROOT_WORDS, CONTROL_BYTES, FRAG_OUT_SLOTS,
    GEOMETRY_PASSTHROUGH_VERSION, GEOMETRY_VERSION, LOCATION_SLOTS, SSBO_GUARDED, SSBO_WRITTEN,
    STORAGE_CANDIDATES_MAX, STORAGE_CANDIDATES_VERSION, STORAGE_POINTER_DEPTH, TEX_SAMPLE_SINT,
    TEX_SAMPLE_UINT, TEX_SHAPE_MASK, TEX_SLOTS,
};
