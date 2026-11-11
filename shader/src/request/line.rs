//! JSON line sent to `totk_xlate --serve`.

use super::bytes::{magic_at, u32_at};
use super::mesh::mesh_control;
use super::names::{FMT_NAMES, GEOMETRY_NAMES, TEX_NAMES};
use super::{HostState, PrepareError, Prepared};
use crate::identity;
use crate::types::{
    Answers, C0_ROOT_TABLES, GEOMETRY_PASSTHROUGH_VERSION, GEOMETRY_VERSION,
    STORAGE_CANDIDATES_VERSION, Stage,
};

const GEOMETRY_OFFSET: usize = 0x800;

pub(crate) fn translation_line(
    prepared: &Prepared,
    code_path: &str,
    c1: &[u8],
    answers: &Answers,
    control: &[u8],
    cache_dir: &str,
    host: &HostState,
) -> Result<String, PrepareError> {
    let mut out = String::new();
    out.push_str("{\"job\":{\"key\":\"");
    out.push_str(&json_escape(&identity::hex_encode(prepared.key.as_bytes())));
    out.push_str("\",\"stage\":\"");
    out.push_str(prepared.stage_name);
    out.push_str("\",\"debug\":false,\"code\":\"");
    out.push_str(&json_escape(code_path));
    out.push_str("\",\"c1\":\"");
    for byte in c1 {
        out.push_str(&format!("{byte:02x}"));
    }
    out.push('"');
    if prepared.source_only {
        // Unprovided binding answers remain unknown; the compiler must defer
        // on any actual query, never accept its ordinary runtime defaults.
        out.push_str(",\"archive_static\":true");
    }
    if magic_at(control, 0x858, b"DKRBANK1") {
        out.push_str(&format!(
            ",\"native_register_banks\":true,\"storage_candidates_version\":{STORAGE_CANDIDATES_VERSION},\"native_bindless_version\":10"
        ));
    }
    if magic_at(control, 0x858, b"DKRBANK1") && magic_at(control, 0x874, b"OOTVIS01") {
        let mode = u32_at(control, 0x87c);
        let ok = (mode == 1 && prepared.stage_name == "cs")
            || (mode == 2 && prepared.stage_name == "ps");
        if !ok {
            return Err(PrepareError::BadProgram("oot visual workaround"));
        }
        out.push_str(&format!(",\"oot_visual_workaround\":{mode}"));
    }
    if prepared.stage == Stage::Task || prepared.stage == Stage::Mesh {
        let raw = mesh_control(control)
            .ok()
            .flatten()
            .ok_or(PrepareError::BadProgram("task/mesh metadata"))?;
        out.push_str(&format!(
            ",\"mesh_version\":2,\"mesh\":{{\"threads\":{},\"payload_words\":{},\"topology\":{},\"max_vertices\":{},\"max_primitives\":{},\"task_threads\":{},\"passed_words\":{},\"local_words\":{},\"task_identity\":\"{:016x}\",\"vertex_sph\":\"",
            raw.threads, raw.payload_words, raw.topology, raw.max_vertices, raw.max_primitives, raw.task_threads,
            raw.passed_words, raw.local_words, raw.task_identity
        ));
        for byte in raw.vertex_sph {
            out.push_str(&format!("{byte:02x}"));
        }
        out.push_str("\",\"primitive_sph\":\"");
        for byte in raw.primitive_sph {
            out.push_str(&format!("{byte:02x}"));
        }
        out.push_str("\"}");
    }
    if prepared.stage == Stage::Geometry {
        let input = answers.geometry_input as u8;
        if input == 0 || input as usize >= GEOMETRY_NAMES.len() {
            return Err(PrepareError::BadProgram("incomplete geometry request"));
        }
        let pass = magic_at(control, GEOMETRY_OFFSET, b"TKGSMETA");
        let version = if pass {
            GEOMETRY_PASSTHROUGH_VERSION
        } else {
            GEOMETRY_VERSION
        };
        out.push_str(&format!(
            ",\"geometry_version\":{version},\"gs_input\":\"{}\"",
            GEOMETRY_NAMES[input as usize]
        ));
        if pass {
            out.push_str(",\"gs_passthrough_skip\":[");
            for i in 0..8 {
                if i != 0 {
                    out.push(',');
                }
                out.push_str(&u32_at(control, GEOMETRY_OFFSET + 24 + i * 4).to_string());
            }
            out.push(']');
        }
    }
    out.push_str(",\"tex\":{");
    let mut sep = "";
    for i in 0..32 {
        let byte = answers.tex[i].to_byte();
        let shape = (byte & 15) as usize;
        let sample = byte & !15;
        if shape != 0 && shape < TEX_NAMES.len() {
            let fmt = match sample {
                16 => "R32Sint",
                32 => "R32Uint",
                _ => "R32Float",
            };
            out.push_str(&format!(
                "{sep}\"{i}\":{{\"type\":\"{}\",\"fmt\":\"{fmt}\"}}",
                TEX_NAMES[shape]
            ));
            sep = ",";
        }
    }
    out.push_str("},\"img\":{");
    sep = "";
    for i in 0..32 {
        let kind = answers.img_type[i] as usize;
        if kind != 0 && kind < TEX_NAMES.len() {
            let format = answers.img_format[i] as usize;
            let name = if format != 0 && format < FMT_NAMES.len() {
                FMT_NAMES[format]
            } else {
                "R8G8B8A8Unorm"
            };
            out.push_str(&format!(
                "{sep}\"{i}\":{{\"type\":\"{}\",\"fmt\":\"{name}\"}}",
                TEX_NAMES[kind]
            ));
            sep = ",";
        }
    }
    out.push_str("},\"attr\":{");
    sep = "";
    for i in 0..32 {
        if answers.attr_type[i] as u8 != 0 {
            out.push_str(&format!(
                "{sep}\"{i}\":\"{}\"",
                attr_name(answers.attr_type[i] as u8)
            ));
            sep = ",";
        }
    }
    out.push_str("},\"fout\":{");
    sep = "";
    for i in 0..8 {
        if answers.frag_out_type[i] as u8 != 0 {
            out.push_str(&format!(
                "{sep}\"{i}\":\"{}\"",
                attr_name(answers.frag_out_type[i] as u8)
            ));
            sep = ",";
        }
    }
    let shared = answers.shared_bytes.max(nvn2_shared(control));
    out.push_str(&format!("}},\"shared\":{shared}"));
    if prepared.stage == Stage::Compute {
        let local = if answers.local.iter().any(|n| *n != 0) {
            [
                answers.local[0] as u32,
                answers.local[1] as u32,
                answers.local[2] as u32,
            ]
        } else {
            [
                u32_at(control, 0x748),
                u32_at(control, 0x74c),
                u32_at(control, 0x750),
            ]
        };
        out.push_str(&format!(
            ",\"local\":[{},{},{}]",
            local[0], local[1], local[2]
        ));
        if magic_at(control, 0x860, b"DKC1") {
            let lay = &control[0x860..];
            out.push_str(&format!(
                ",\"c0\":[{},{},{},{}],\"c0_version\":2,\"c0_roots\":[",
                lay[4], lay[5], lay[6], lay[7]
            ));
            for i in 0..C0_ROOT_TABLES {
                if i != 0 {
                    out.push(',');
                }
                out.push_str(&lay[12 + i].to_string());
            }
            out.push(']');
        }
    }
    if prepared.stage == Stage::Fragment && control[0x718] & 1 != 0 {
        out.push_str(",\"early_fragment_tests\":true");
    }
    let subgroup = match prepared.stage_name {
        "gs" => host.geometry_subgroup.ok_or(PrepareError::HostContract)?,
        "task" | "mesh" => 32,
        "vs" => host.caps.subgroup.vertex,
        "cs" => host.caps.subgroup.compute,
        _ => host.caps.subgroup.fragment,
    };
    if !host.caps.float64 {
        out.push_str(",\"softfloat64\":true");
    }
    if host.caps.physical_storage {
        out.push_str(",\"physical_storage\":true");
    }
    if host.caps.storage_align != 0 {
        out.push_str(&format!(",\"sbuf_align\":{}", host.caps.storage_align));
    }
    if subgroup != 32 {
        out.push_str(&format!(",\"subgroup\":{subgroup}"));
    }
    if host.matrix_max_shared != 0 && prepared.stage == Stage::Compute {
        out.push_str(&format!(
            ",\"native_cooperative_matrix\":true,\"max_shared_memory\":{}",
            host.matrix_max_shared
        ));
    }
    if host.caps.gather_bits != 0 {
        out.push_str(&format!(",\"gather_bias\":{}", host.caps.gather_bits));
    }
    out.push_str("},\"out\":\"");
    out.push_str(&json_escape(cache_dir));
    out.push_str("\"}");
    Ok(out)
}

fn attr_name(scalar: u8) -> &'static str {
    match scalar {
        1 => "sint",
        2 => "uint",
        _ => "float",
    }
}

fn nvn2_shared(control: &[u8]) -> u32 {
    if magic_at(control, 0x860, b"DKC1") {
        u32_at(control, 0x868)
    } else {
        0
    }
}

pub(crate) fn json_escape(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        let c = ch as u32;
        if c == '"' as u32 || c == '\\' as u32 {
            out.push('\\');
            out.push(char::from_u32(c).unwrap_or('?'));
        } else if (0x20..0x7f).contains(&c) {
            out.push(char::from_u32(c).unwrap_or('?'));
        } else if c >= 0x10000 {
            let c = c - 0x10000;
            out.push_str(&format!(
                "\\u{:04x}\\u{:04x}",
                0xd800 + (c >> 10),
                0xdc00 + (c & 0x3ff)
            ));
        } else {
            out.push_str(&format!("\\u{c:04x}"));
        }
    }
    out
}
