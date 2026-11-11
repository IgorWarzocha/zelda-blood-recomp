//! One translator request: program checks, then the JSON line.
//!
//! Ampere control blocks are rejected here. `nvn2_lower` adapts them before a
//! request exists. This module does not lower Maxwell or Ampere programs.

mod bytes;
mod geometry;
mod line;
mod mesh;
mod names;
mod prepare;

pub(crate) use bytes::u32_at;
pub(crate) use geometry::{geometry_control_get, geometry_mask_ok};
pub(crate) use line::{json_escape, translation_line};
pub(crate) use names::{FMT_NAMES, GEOMETRY_NAMES, GEOMETRY_OUTPUTS, GEOMETRY_VERTICES};
pub(crate) use prepare::prepare;

use crate::types::{CacheKey, GeometryContract, HostCaps, InputId, MeshInfo, Stage};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PrepareError {
    AmpereNotLowered,
    HostContract,
    BadProgram(&'static str),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct HostState {
    pub caps: HostCaps,
    pub geometry_subgroup: Option<u32>,
    pub matrix_max_shared: u32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Prepared {
    pub source_only: bool,
    pub stage: Stage,
    pub stage_name: &'static str,
    pub length: u32,
    pub skip: u32,
    pub c1_len: u32,
    pub code_hash: [u8; 32],
    pub key: CacheKey,
    pub input_id: InputId,
    pub final_key: bool,
    pub require_c0: bool,
    pub lowered_body: bool,
    pub geometry: Option<GeometryContract>,
    pub geometry_skip: [u32; 8],
    pub geometry_source_passthrough: bool,
    pub mesh: Option<MeshInfo>,
}

pub(crate) fn stage_name(stage: Stage) -> Option<&'static str> {
    Some(match stage {
        Stage::Vertex => "vs",
        Stage::TessControl | Stage::TessEval => return None,
        Stage::Geometry => "gs",
        Stage::Fragment => "ps",
        Stage::Compute => "cs",
        Stage::Task => "task",
        Stage::Mesh => "mesh",
    })
}
