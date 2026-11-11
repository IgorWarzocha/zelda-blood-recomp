//! Validate one NVN program and name its cache identity.

use super::bytes::{is_nvn2, magic_at, u32_at};
use super::geometry::{GEOMETRY_OFFSET, geometry_control_get, geometry_lowered};
use super::mesh::{mesh_control, mesh_info};
use super::names::{GEOMETRY_NAMES, GEOMETRY_VERTICES};
use super::{HostState, PrepareError, Prepared, stage_name};
use crate::identity::{self, UseMask};
use crate::types::{
    Answers, CONTROL_BYTES, GEOMETRY_PASSTHROUGH_VERSION, GEOMETRY_VERSION, GeometryContract,
    GeometryInput, GeometryOutput, InputId, Stage,
};

const CODE_SKIP: u32 = 0x30;

pub(crate) fn prepare(
    stage: Stage,
    control: &[u8],
    code: &[u8],
    c1: &[u8],
    answers: &Answers,
    host: &HostState,
    identity: &[u8; 32],
    known_use: Option<UseMask>,
) -> Result<(Prepared, Vec<u8>), PrepareError> {
    if control.len() != CONTROL_BYTES {
        return Err(PrepareError::BadProgram("control section"));
    }
    if is_nvn2(control) {
        return Err(PrepareError::AmpereNotLowered);
    }
    let stage_name =
        stage_name(stage).ok_or(PrepareError::BadProgram("stage is not translated"))?;
    if stage == Stage::Compute && magic_at(control, 0x860, b"DKC0") {
        return Err(PrepareError::BadProgram("old nvn2 compute control"));
    }
    let require_c0 = stage == Stage::Compute && magic_at(control, 0x860, b"DKC1");
    if magic_at(control, 0x858, b"DKRBANK1") && magic_at(control, 0x874, b"OOTVIS01") {
        let mode = u32_at(control, 0x87c);
        let ok = (mode == 1 && stage == Stage::Compute) || (mode == 2 && stage == Stage::Fragment);
        if !ok {
            return Err(PrepareError::BadProgram("oot visual workaround"));
        }
    }

    let mesh = if stage == Stage::Task || stage == Stage::Mesh {
        let raw =
            mesh_control(control).map_err(|_| PrepareError::BadProgram("task/mesh metadata"))?;
        let raw = raw.ok_or(PrepareError::BadProgram("task/mesh metadata"))?;
        if raw.stage != stage as u32 {
            return Err(PrepareError::BadProgram("task/mesh metadata"));
        }
        Some(mesh_info(stage, &raw))
    } else {
        None
    };

    let length = u32_at(control, 0x704);
    let c1_off = u32_at(control, 0x700);
    let skip = if stage == Stage::Compute {
        0
    } else {
        CODE_SKIP
    };
    if code.len() < length as usize || c1_off > length || skip >= length {
        return Err(PrepareError::BadProgram("bad program lengths"));
    }
    let c1_len = length - c1_off;
    let c1_bytes = if c1.is_empty() {
        code[c1_off as usize..length as usize].to_vec()
    } else if c1.len() >= c1_len as usize {
        c1[..c1_len as usize].to_vec()
    } else {
        return Err(PrepareError::BadProgram("c1"));
    };

    let (geometry, geometry_skip, lowered_body, source_pass) = if stage == Stage::Geometry {
        decode_geometry(control, code, length, answers.geometry_input, host)?
    } else if answers.geometry_input != GeometryInput::None
        || magic_at(control, GEOMETRY_OFFSET, b"TKGSMETA")
    {
        return Err(PrepareError::BadProgram("geometry input on another stage"));
    } else {
        (None, [0; 8], false, false)
    };

    let geometry_suffix =
        geometry.map(|contract| (contract.version, answers.geometry_input as u32));
    let code_hash = identity::code_hash(
        stage as u32,
        control,
        &code[..length as usize],
        &c1_bytes,
        geometry_suffix,
    );
    let (key, input_id, final_key) = match known_use {
        Some(mask) => {
            let iid = identity::input_id(&code_hash, &identity::mask_answers(answers, &mask));
            (identity::cache_key(identity, &iid), iid, true)
        }
        None => (
            identity::provisional_key(identity, &code_hash, answers),
            InputId::from([0; 32]),
            false,
        ),
    };
    Ok((
        Prepared {
            source_only: false,
            stage,
            stage_name,
            length,
            skip,
            c1_len,
            code_hash,
            key,
            input_id,
            final_key,
            require_c0,
            lowered_body,
            geometry,
            geometry_skip,
            geometry_source_passthrough: source_pass,
            mesh,
        },
        c1_bytes,
    ))
}

fn decode_geometry(
    control: &[u8],
    code: &[u8],
    length: u32,
    input: GeometryInput,
    host: &HostState,
) -> Result<(Option<GeometryContract>, [u32; 8], bool, bool), PrepareError> {
    if host.geometry_subgroup.is_none() {
        return Err(PrepareError::HostContract);
    }
    let input_byte = input as u8;
    if input_byte == 0 || input_byte as usize >= GEOMETRY_NAMES.len() {
        return Err(PrepareError::BadProgram("incomplete geometry request"));
    }
    let c1_off = u32_at(control, 0x700);
    if c1_off < CODE_SKIP + 0x60 || (c1_off - CODE_SKIP) % 8 != 0 || (length - CODE_SKIP) % 8 != 0 {
        return Err(PrepareError::BadProgram("incomplete geometry request"));
    }
    if code.len() < 0x44 {
        return Err(PrepareError::BadProgram("unsupported geometry sph"));
    }
    let mut sph = [0u32; 5];
    for (i, word) in sph.iter_mut().enumerate() {
        *word = u32_at(code, 0x30 + i * 4);
    }
    let output = (sph[3] >> 24) & 15;
    if (sph[0] >> 10) & 15 != 4
        || sph[2] >> 24 == 0
        || sph[4] & 0xfff == 0
        || !matches!(output, 1 | 6 | 7)
    {
        return Err(PrepareError::BadProgram("unsupported geometry sph"));
    }
    let mut skip = [0u32; 8];
    let metadata = geometry_control_get(control, &code[..length as usize], Some(&mut skip));
    let pass = sph[0] & (1 << 24) != 0;
    if metadata < 0 || pass != (metadata == 1) || (pass && input != GeometryInput::Triangles) {
        return Err(PrepareError::BadProgram("geometry metadata"));
    }
    if magic_at(control, 0x860, b"DKC1") || magic_at(control, 0x860, b"DKC0") {
        return Err(PrepareError::BadProgram("compute layout on geometry"));
    }
    let mut contract = GeometryContract {
        version: GEOMETRY_VERSION,
        input,
        input_vertices: GEOMETRY_VERTICES[input_byte as usize],
        output: match output {
            1 => GeometryOutput::Points,
            6 => GeometryOutput::LineStrip,
            _ => GeometryOutput::TriangleStrip,
        },
        invocations: sph[2] >> 24,
        max_output_vertices: sph[4] & 0xfff,
        passthrough: 0,
    };
    let lowered = if pass {
        contract.version = GEOMETRY_PASSTHROUGH_VERSION;
        contract.max_output_vertices = 3;
        geometry_lowered(control)
    } else {
        false
    };
    Ok((Some(contract), skip, lowered, pass))
}
