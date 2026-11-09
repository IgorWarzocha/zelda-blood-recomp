//! Geometry and mesh SPIR-V must agree with the JSON contract.

use super::spirv::Interface;
use crate::types::{GeometryContract, MeshInfo, ScalarType, Stage};

pub(crate) fn passthrough_locations(
    interface: &Interface,
    skip: &[u32; 8],
    lowered_body: bool,
) -> bool {
    if interface.geometry_position != 3 {
        return false;
    }
    let mut locations = 0u32;
    for i in 0..32 {
        if (skip[1 + i / 8] >> ((i % 8) * 4)) & 15 == 0 {
            locations |= 1 << i;
        }
    }
    let inputs = interface.inputs.mask;
    let outputs = interface.outputs.mask;
    if lowered_body {
        if inputs & locations != locations || outputs & locations != locations {
            return false;
        }
    } else if inputs & locations != locations || outputs != locations {
        return false;
    }
    for i in 0..32 {
        if locations & (1 << i) == 0 {
            continue;
        }
        let left = interface.inputs.slots[i];
        let right = interface.outputs.slots[i];
        if left.scalar_bits != 32
            || right.scalar_bits != 32
            || left.comps != 4
            || right.comps != 4
            || left.packed != 0
            || right.packed != 0
            || left.scalar as u8 > ScalarType::Uint as u8
            || left.scalar != right.scalar
        {
            return false;
        }
    }
    true
}

pub(crate) fn geometry_spirv(
    words: &[u32],
    stage: Stage,
    geometry: Option<&GeometryContract>,
) -> bool {
    let gs = stage == Stage::Geometry;
    if words.len() < 5 {
        return !gs;
    }
    let mut entry = 0u32;
    let mut modes = 0u32;
    let mut capability = false;
    let mut i = 5usize;
    while i < words.len() {
        let len = (words[i] >> 16) as usize;
        let op = words[i] & 0xffff;
        if len == 0 || len > words.len() - i {
            return false;
        }
        let a = &words[i + 1..i + len];
        if op == 17 && !a.is_empty() {
            if a[0] == 5251 {
                return false;
            }
            if a[0] == 2 {
                capability = true;
            }
        } else if op == 10 && !a.is_empty() {
            let bytes = a
                .iter()
                .flat_map(|word| word.to_le_bytes())
                .collect::<Vec<_>>();
            if bytes
                .windows(34)
                .any(|window| window == b"SPV_NV_geometry_shader_passthrough\0")
            {
                return false;
            }
        } else if (op == 71 && a.len() >= 2 && a[1] == 5250)
            || (op == 72 && a.len() >= 3 && a[2] == 5250)
        {
            return false;
        } else if op == 15 {
            if a.len() < 3 || (!gs && a[0] == 3) {
                return false;
            }
            if gs {
                let name = a
                    .get(2..)
                    .unwrap_or(&[])
                    .iter()
                    .flat_map(|word| word.to_le_bytes())
                    .collect::<Vec<_>>();
                let contract = geometry;
                if entry != 0
                    || a[0] != 3
                    || a[1] == 0
                    || contract.is_none()
                    || name.get(..5) != Some(b"main\0")
                {
                    return false;
                }
                entry = a[1];
            }
        } else if gs && op == 16 {
            let Some(contract) = geometry else {
                return false;
            };
            if a.len() < 2 || entry == 0 || a[0] != entry {
                return false;
            }
            let bit;
            if (19..=23).contains(&a[1]) {
                bit = 1;
                if a.len() != 2 || a[1] != 18 + contract.input as u32 {
                    return false;
                }
            } else if a[1] == 0 {
                bit = 2;
                if a.len() != 3 || a[2] != contract.invocations {
                    return false;
                }
            } else if a[1] == 26 {
                bit = 4;
                if a.len() != 3 || a[2] != contract.max_output_vertices {
                    return false;
                }
            } else if (27..=29).contains(&a[1]) {
                bit = 8;
                if a.len() != 2 || a[1] != 26 + contract.output as u32 {
                    return false;
                }
            } else {
                return false;
            }
            if modes & bit != 0 {
                return false;
            }
            modes |= bit;
        }
        i += len;
    }
    !gs || (entry != 0 && capability && modes == 15)
}

pub(crate) fn mesh_spirv(words: &[u32], stage: Stage, mesh: &MeshInfo) -> bool {
    if words.len() < 5 || words[0] != 0x0723_0203 || words[1] < 0x0001_0400 {
        return false;
    }
    let mut entry = 0u32;
    let mut entries = 0u32;
    let mut modes = 0u32;
    let mut payloads = 0u32;
    let mut capability = 0u32;
    let mut emit = 0u32;
    let mut outputs = 0u32;
    let mut i = 5usize;
    while i < words.len() {
        let len = (words[i] >> 16) as usize;
        let op = words[i] & 0xffff;
        if len == 0 || len > words.len() - i {
            return false;
        }
        let a = &words[i + 1..i + len];
        if op == 17 && len == 2 && a.first() == Some(&5283) {
            capability += 1;
        } else if op == 15 {
            let model = if stage == Stage::Task { 5364 } else { 5365 };
            if a.len() < 3 || a[0] != model {
                return false;
            }
            entry = a[1];
            entries += 1;
        } else if op == 59 && a.len() >= 3 && a[2] == 5402 {
            payloads += 1;
        } else if op == 5294 {
            emit += 1;
        } else if op == 5295 {
            outputs += 1;
        } else if op == 16 {
            if a.len() < 2 || entry == 0 || a[0] != entry {
                return false;
            }
            let bit;
            if a[1] == 17 {
                bit = 1;
                if a.len() != 5 || a[2] != mesh.threads || a[3] != 1 || a[4] != 1 {
                    return false;
                }
            } else if stage == Stage::Mesh && a[1] == 26 {
                bit = 2;
                if a.len() != 3 || a[2] != mesh.max_vertices {
                    return false;
                }
            } else if stage == Stage::Mesh && a[1] == 5270 {
                bit = 4;
                if a.len() != 3 || a[2] != mesh.max_primitives {
                    return false;
                }
            } else if stage == Stage::Mesh
                && a[1]
                    == match mesh.topology {
                        0 => 27,
                        1 => 5269,
                        _ => 5298,
                    }
            {
                bit = 8;
                if a.len() != 2 {
                    return false;
                }
            } else {
                return false;
            }
            if modes & bit != 0 {
                return false;
            }
            modes |= bit;
        }
        i += len;
    }
    entries == 1
        && capability == 1
        && payloads == 1
        && if stage == Stage::Task {
            modes == 1 && emit == 1 && outputs == 0
        } else {
            modes == 15 && outputs == 1 && emit == 0
        }
}
