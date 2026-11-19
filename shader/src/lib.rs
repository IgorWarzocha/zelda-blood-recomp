//! Original Ampere source discovery, direct SPIR-V compilation and checked artifacts.

#![deny(unsafe_code)]

pub mod ampere;
pub mod archive;
pub mod compute_requests;
pub mod native;
pub mod scene;

mod formats;
mod identity;
mod sha256;
mod types;

pub use types::{
    AnswerError, Answers, C0_ROOT_TABLES, C0_ROOT_WORDS, C0Layout, CONTROL_BYTES, CacheKey,
    FRAG_OUT_SLOTS, GEOMETRY_PASSTHROUGH_VERSION, GEOMETRY_VERSION, GeometryContract,
    GeometryInput, GeometryOutput, InputId, IoSlot, LOCATION_SLOTS, Locations, MeshInfo, Resource,
    ResourceKind, SSBO_FAULT_BUFFER, SSBO_GUARDED, SSBO_WRITTEN, STORAGE_CANDIDATES_MAX,
    STORAGE_CANDIDATES_VERSION, STORAGE_POINTER_DEPTH, SampleClass, ScalarType, Stage,
    TEX_SAMPLE_SINT, TEX_SAMPLE_UINT, TEX_SHAPE_MASK, TEX_SLOTS, TextureAnswer, TextureShape,
    TranslatedShader, WordOp,
};
