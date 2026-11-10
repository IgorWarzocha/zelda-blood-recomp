//! Reflection of one translator result.
//!
//! `.res.json` is the service's resource list. SPIR-V supplies interface locations
//! and the compute workgroup size. The checks match `reflect` in `gfx_shader.c`:
//! a zero-filled or stage-less file is not a vertex shader, and a geometry,
//! task, or mesh module has to agree with its JSON contract.

use crate::identity::UseMask;
use crate::types::{
    C0Layout, GeometryContract, Locations, MeshInfo, Resource, STORAGE_CANDIDATES_VERSION, Stage,
};

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ReflectFlags {
    pub require_c0: bool,
    pub lowered_body: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ReflectHost {
    pub geometry_subgroup: Option<u32>,
    pub matrix_max_shared: u32,
}

#[derive(Clone, Debug)]
pub(crate) struct Reflection {
    pub stage: Stage,
    pub spirv: Vec<u32>,
    pub uniform_buffers: Vec<Resource>,
    pub storage_buffers: Vec<Resource>,
    pub textures: Vec<Resource>,
    pub images: Vec<Resource>,
    pub inputs: Locations,
    pub outputs: Locations,
    pub fragment_output_map: u32,
    pub local_size: [u32; 3],
    pub geometry: Option<GeometryContract>,
    pub geometry_skip: [u32; 8],
    pub geometry_source_passthrough: bool,
    pub mesh: Option<MeshInfo>,
    pub c0: Option<C0Layout>,
    pub requires_cooperative_matrix: bool,
    pub use_mask: UseMask,
}

mod built;
mod c0;
mod contract;
mod interlock;
mod json;
mod native;
mod resource;
mod scan;
mod spirv;
mod stage_spirv;

use c0::{c0_layout, storage_version};
use contract::{cooperative_matrix, geometry_json, mesh_json, stage_of};
use json::{json_i32_bits, json_objects, json_slot_mask, member_present};
use resource::{add_res, check_resources, finish};
use scan::{skip_ws, token_end};
use spirv::reflect_spirv;
use stage_spirv::{geometry_spirv, mesh_spirv, passthrough_locations};

pub(crate) fn parse_shader(
    res: &[u8],
    spirv: &[u8],
    host: &ReflectHost,
    flags: ReflectFlags,
) -> Option<Reflection> {
    if res.contains(&0) {
        return None;
    }
    let words = spirv_words(spirv)?;
    reflect(res, words, host, flags)
}

fn spirv_words(bytes: &[u8]) -> Option<Vec<u32>> {
    if bytes.len() < 20 || bytes.len() % 4 != 0 {
        return None;
    }
    let mut words: Vec<u32> = bytes
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    if words[0] != 0x0723_0203 || !spirv_complete(&words) {
        return None;
    }
    interlock::strip_unused(&mut words);
    Some(words)
}

fn spirv_complete(words: &[u32]) -> bool {
    let mut i = 5usize;
    while i < words.len() {
        let len = (words[i] >> 16) as usize;
        if len == 0 {
            return false;
        }
        i = i.saturating_add(len);
    }
    i == words.len()
}

fn reflect(
    doc: &[u8],
    spirv: Vec<u32>,
    host: &ReflectHost,
    flags: ReflectFlags,
) -> Option<Reflection> {
    let end = token_end(doc, 0)?;
    if skip_ws(doc, end) != doc.len() {
        return None;
    }
    let stage = stage_of(doc)?;
    let fragment_output_map = if stage == Stage::Fragment {
        json_i32_bits(doc, "frag_out_map")?
    } else {
        0
    };
    let requires_cooperative_matrix = cooperative_matrix(doc, stage, host)?;
    let mesh = if stage == Stage::Task || stage == Stage::Mesh {
        let info = mesh_json(doc, stage)?;
        if !mesh_spirv(&spirv, stage, &info) {
            return None;
        }
        Some(info)
    } else if member_present(doc, "mesh_version") || member_present(doc, "mesh") {
        return None;
    } else {
        None
    };

    let (geometry, geometry_skip, geometry_source_passthrough) = if stage == Stage::Geometry {
        if host.geometry_subgroup.unwrap_or(0) == 0 {
            return None;
        }
        geometry_json(doc)?
    } else if member_present(doc, "geometry_version")
        || member_present(doc, "gs_input")
        || member_present(doc, "geometry")
        || member_present(doc, "gs_passthrough_skip")
    {
        return None;
    } else {
        (None, [0u32; 8], false)
    };
    if !geometry_spirv(&spirv, stage, geometry.as_ref()) {
        return None;
    }

    let c0 = c0_layout(doc, stage, flags.require_c0)?;
    let storage_version = storage_version(doc);
    if (flags.require_c0 && storage_version != STORAGE_CANDIDATES_VERSION as i32)
        || (storage_version != 0 && storage_version != STORAGE_CANDIDATES_VERSION as i32)
    {
        return None;
    }

    let mut built = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    for (kind, name) in ["cbufs", "sbufs", "textures", "images"]
        .into_iter()
        .enumerate()
    {
        for object in json_objects(doc, name) {
            built[kind].push(add_res(kind, object, stage, c0.as_ref())?);
        }
    }
    check_resources(&built, storage_version)?;
    let interface = reflect_spirv(&spirv, stage, geometry_source_passthrough);
    if geometry_source_passthrough
        && !passthrough_locations(&interface, &geometry_skip, flags.lowered_body)
    {
        return None;
    }

    let mut use_mask = UseMask {
        slots: json_slot_mask(doc, "tex_queried") | json_slot_mask(doc, "img_queried"),
        attrs: 0,
        fouts: 0,
    };
    if stage == Stage::Vertex {
        use_mask.attrs = interface.inputs.mask;
    } else if stage == Stage::Fragment {
        use_mask.fouts = interface.outputs.mask & 0xff;
    }
    let [uniforms, storage, textures, images] = built;
    Some(Reflection {
        stage,
        spirv,
        uniform_buffers: finish(uniforms),
        storage_buffers: finish(storage),
        textures: finish(textures),
        images: finish(images),
        inputs: interface.inputs,
        outputs: interface.outputs,
        fragment_output_map,
        local_size: interface.local_size,
        geometry,
        geometry_skip,
        geometry_source_passthrough,
        mesh,
        c0,
        requires_cooperative_matrix,
        use_mask,
    })
}
