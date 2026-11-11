//! Versioned task and mesh context at control `+0x780`.

use super::bytes::{u32_at, u64_at};
use crate::types::{MeshInfo, Stage};

const MESH_OFFSET: usize = 0x780;
const MESH_SIZE: usize = 216;

pub(crate) struct MeshRaw {
    pub stage: u32,
    pub threads: u32,
    pub payload_words: u32,
    pub topology: u32,
    pub max_vertices: u32,
    pub max_primitives: u32,
    pub task_threads: u32,
    pub passed_words: u32,
    pub local_words: u32,
    pub vertex_sph: [u8; 80],
    pub primitive_sph: [u8; 80],
    pub task_identity: u64,
}

/// `Ok(None)` absent, `Err` malformed.
pub(crate) fn mesh_control(control: &[u8]) -> Result<Option<MeshRaw>, ()> {
    if control.len() < MESH_OFFSET + MESH_SIZE {
        return Err(());
    }
    let p = &control[MESH_OFFSET..MESH_OFFSET + MESH_SIZE];
    if &p[..8] != b"TKMSHCTX" {
        return Ok(None);
    }
    let raw = MeshRaw {
        stage: u32_at(p, 12),
        threads: u32_at(p, 16),
        payload_words: u32_at(p, 20),
        topology: u32_at(p, 24),
        max_vertices: u32_at(p, 28),
        max_primitives: u32_at(p, 32),
        task_threads: u32_at(p, 36),
        passed_words: u32_at(p, 40),
        local_words: u32_at(p, 44),
        vertex_sph: p[48..128].try_into().map_err(|_| ())?,
        primitive_sph: p[128..208].try_into().map_err(|_| ())?,
        task_identity: u64_at(p, 208),
    };
    if u32_at(p, 8) != 2
        || (raw.stage != 6 && raw.stage != 7)
        || u32_at(control, 0x714) != raw.stage
        || raw.threads == 0
        || raw.threads > 63
        || raw.payload_words == 0
        || raw.payload_words > 511 * 32
        || !matches!(raw.topology, 0 | 1 | 4)
        || (raw.stage == 7
            && (raw.max_vertices == 0
                || raw.max_vertices > 511
                || raw.max_primitives == 0
                || raw.max_primitives > 1023))
        || raw.task_threads > 63
        || raw.passed_words > raw.payload_words
        || raw.local_words != raw.payload_words
        || raw.payload_words % 32 != 0
        || raw.passed_words % 32 != 0
        || (if raw.task_threads != 0 {
            raw.task_identity == 0 || raw.passed_words == 0
        } else {
            raw.task_identity != 0 || raw.passed_words != 0 || raw.payload_words != 32
        })
        || (raw.stage == 6
            && (raw.task_threads != raw.threads
                || raw.task_threads == 0
                || raw.max_vertices != 0
                || raw.max_primitives != 0))
    {
        return Err(());
    }
    Ok(Some(raw))
}

pub(crate) fn mesh_info(stage: Stage, raw: &MeshRaw) -> MeshInfo {
    let mut info = MeshInfo {
        threads: raw.threads,
        payload_words: raw.payload_words,
        topology: raw.topology,
        max_vertices: raw.max_vertices,
        max_primitives: raw.max_primitives,
        shared_bytes: 0,
        task_threads: raw.task_threads,
        vertex_components: 0,
        primitive_components: 0,
    };
    if stage != Stage::Mesh {
        return info;
    }
    let sphs = [raw.vertex_sph, raw.primitive_sph];
    let mut lines = [0u32; 2];
    let mut components = [0u32; 2];
    for (part, sph) in sphs.iter().enumerate() {
        // Native VPRS is system-A word23 (NVC797 SPHv4 OMAP bit423).
        if sph[52] & 0x80 != 0 {
            lines[part] += 1;
            components[part] += 1;
        }
        let builtin = sph[53] as u32;
        for bit in 0..8 {
            lines[part] += (builtin >> bit) & 1;
        }
        for bit in 0..4 {
            components[part] += (builtin >> bit) & 1;
        }
        if builtin & 0xf0 != 0 {
            components[part] += 4;
        }
        for attr in 0..32 {
            let mask = (sph[54 + attr / 2] as u32 >> ((attr & 1) * 4)) & 15;
            for bit in 0..4 {
                lines[part] += (mask >> bit) & 1;
            }
            if mask != 0 {
                components[part] += 4;
            }
        }
    }
    let words = ((raw.max_vertices + 31) / 32) * lines[0] * 32
        + ((raw.max_primitives + 31) / 32) * lines[1] * 32;
    let indices = match raw.topology {
        0 => 1,
        1 => 2,
        _ => 3,
    };
    info.shared_bytes =
        4 * ((if words == 0 { 1 } else { words }) + 4 + indices * raw.max_primitives + 1);
    info.vertex_components = components[0];
    info.primitive_components = components[1];
    info
}
