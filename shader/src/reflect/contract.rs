//! Stage, geometry, and mesh contracts read from reflection JSON.

use super::ReflectHost;
use super::json::{json_string_is, json_uint, member_present};
use super::scan::{Member, member, skip_ws, token_end};
use crate::request::{self, GEOMETRY_NAMES, GEOMETRY_OUTPUTS, GEOMETRY_VERTICES};
use crate::types::{
    GEOMETRY_VERSION, GeometryContract, GeometryInput, GeometryOutput, MeshInfo, Stage,
};

pub(crate) fn stage_of(doc: &[u8]) -> Option<Stage> {
    let Member::At(value) = member(doc, "stage") else {
        return None;
    };
    Some(if json_string_is(value, "vs") {
        Stage::Vertex
    } else if json_string_is(value, "ps") {
        Stage::Fragment
    } else if json_string_is(value, "cs") {
        Stage::Compute
    } else if json_string_is(value, "gs") {
        Stage::Geometry
    } else if json_string_is(value, "task") {
        Stage::Task
    } else if json_string_is(value, "mesh") {
        Stage::Mesh
    } else {
        return None;
    })
}

pub(crate) fn cooperative_matrix(doc: &[u8], stage: Stage, host: &ReflectHost) -> Option<bool> {
    match member(doc, "native_cooperative_matrix") {
        Member::Absent => Some(false),
        Member::Bad => None,
        Member::At(value) => {
            let end = token_end(value, 0)?;
            let token = &value[..end];
            if token == b"true" {
                if stage != Stage::Compute || host.matrix_max_shared == 0 {
                    return None;
                }
                let scratch = json_uint(doc, "matrix_shared_bytes")?;
                let total = json_uint(doc, "shared_bytes")?;
                if scratch == 0 || total < scratch || total > host.matrix_max_shared {
                    return None;
                }
                Some(true)
            } else if token == b"false" {
                Some(false)
            } else {
                None
            }
        }
    }
}

pub(crate) fn mesh_json(doc: &[u8], stage: Stage) -> Option<MeshInfo> {
    if json_uint(doc, "mesh_version")? != 2 {
        return None;
    }
    let Member::At(value) = member(doc, "mesh") else {
        return None;
    };
    if value.first() != Some(&b'{') {
        return None;
    }
    let end = token_end(value, 0)?;
    let mesh = &value[..end];
    let info = MeshInfo {
        threads: json_uint(mesh, "threads")?,
        payload_words: json_uint(mesh, "payload_words")?,
        topology: json_uint(mesh, "topology")?,
        max_vertices: json_uint(mesh, "max_vertices")?,
        max_primitives: json_uint(mesh, "max_primitives")?,
        shared_bytes: json_uint(mesh, "shared_bytes")?,
        task_threads: json_uint(mesh, "task_threads")?,
        vertex_components: json_uint(mesh, "vertex_components")?,
        primitive_components: json_uint(mesh, "primitive_components")?,
    };
    if info.threads == 0
        || info.threads > 63
        || info.payload_words == 0
        || info.payload_words > 511 * 32
        || !matches!(info.topology, 0 | 1 | 4)
        || info.max_vertices > 511
        || info.max_primitives > 1023
        || info.task_threads > 63
        || info.vertex_components > 136
        || info.primitive_components > 139
        || (stage == Stage::Mesh && (info.max_vertices == 0 || info.max_primitives == 0))
    {
        return None;
    }
    Some(info)
}

pub(crate) fn geometry_json(doc: &[u8]) -> Option<(Option<GeometryContract>, [u32; 8], bool)> {
    let version = json_uint(doc, "geometry_version")?;
    if version != GEOMETRY_VERSION && version != crate::types::GEOMETRY_PASSTHROUGH_VERSION {
        return None;
    }
    let Member::At(input) = member(doc, "gs_input") else {
        return None;
    };
    let mut geometry_input = 0u8;
    for (index, name) in GEOMETRY_NAMES.iter().enumerate().skip(1) {
        if json_string_is(input, name) {
            geometry_input = index as u8;
        }
    }
    let Member::At(object) = member(doc, "geometry") else {
        return None;
    };
    if geometry_input == 0 || object.first() != Some(&b'{') {
        return None;
    }
    let end = token_end(object, 0)?;
    let body = &object[..end];
    let Member::At(pass) = member(body, "passthrough") else {
        return None;
    };
    if pass.len() < 5 || &pass[..5] != b"false" {
        return None;
    }
    let input_vertices = json_uint(body, "input_vertices")?;
    let invocations = json_uint(body, "invocations")?;
    let max_output_vertices = json_uint(body, "max_output_vertices")?;
    if input_vertices != GEOMETRY_VERTICES[geometry_input as usize]
        || invocations == 0
        || invocations > 255
        || max_output_vertices == 0
        || max_output_vertices > 4095
    {
        return None;
    }
    let mut output = 0u8;
    if let Member::At(text) = member(body, "output_topology") {
        for (index, name) in GEOMETRY_OUTPUTS.iter().enumerate().skip(1) {
            if json_string_is(text, name) {
                output = index as u8;
            }
        }
    }
    let source = member(body, "source_passthrough");
    let mut skip = [0u32; 8];
    let source_pass = version == crate::types::GEOMETRY_PASSTHROUGH_VERSION;
    if source_pass {
        let Member::At(flag) = source else {
            return None;
        };
        if flag.len() < 4 || &flag[..4] != b"true" || !geometry_skip_json(doc, &mut skip) {
            return None;
        }
        if geometry_input != GeometryInput::Triangles as u8
            || input_vertices != 3
            || invocations != 1
            || max_output_vertices != 3
            || output != GeometryOutput::TriangleStrip as u8
        {
            return None;
        }
    } else if !matches!(source, Member::Absent) || member_present(doc, "gs_passthrough_skip") {
        return None;
    }
    if output == 0 {
        return None;
    }
    let contract = GeometryContract {
        version,
        input: match geometry_input {
            1 => GeometryInput::Points,
            2 => GeometryInput::Lines,
            3 => GeometryInput::LinesAdjacency,
            4 => GeometryInput::Triangles,
            _ => GeometryInput::TrianglesAdjacency,
        },
        input_vertices,
        output: match output {
            1 => GeometryOutput::Points,
            2 => GeometryOutput::LineStrip,
            _ => GeometryOutput::TriangleStrip,
        },
        invocations,
        max_output_vertices,
        passthrough: 0,
    };
    Some((Some(contract), skip, source_pass))
}

pub(crate) fn geometry_skip_json(doc: &[u8], skip: &mut [u32; 8]) -> bool {
    let Member::At(mut value) = member(doc, "gs_passthrough_skip") else {
        return false;
    };
    if value.first() != Some(&b'[') {
        return false;
    }
    value = &value[1..];
    for i in 0..8 {
        let start = skip_ws(value, 0);
        value = &value[start..];
        let Some(end) = token_end(value, 0) else {
            return false;
        };
        if end == 0 || !value[0].is_ascii_digit() {
            return false;
        }
        let mut number = 0u32;
        for &byte in &value[..end] {
            if !byte.is_ascii_digit() {
                return false;
            }
            let Some(next) = number
                .checked_mul(10)
                .and_then(|n| n.checked_add((byte - b'0') as u32))
            else {
                return false;
            };
            number = next;
        }
        skip[i] = number;
        let after = skip_ws(value, end);
        let expect = if i == 7 { b']' } else { b',' };
        if after >= value.len() || value[after] != expect {
            return false;
        }
        value = &value[after + 1..];
    }
    request::geometry_mask_ok(skip)
}
