//! Stored `.in` programs, addressed by input id.

use std::fs;
use std::path::{Path, PathBuf};

use super::error::ServicePaths;
use super::pair::{read_pair, read_u32, write_atomic};
use super::resolve::{entry_matches, host_of, insert};
use super::state::{Entry, State};
use crate::identity;
use crate::reflect::ReflectFlags;
use crate::request::{self, Prepared};
use crate::types::{
    Answers, CONTROL_BYTES, CacheKey, GEOMETRY_PASSTHROUGH_VERSION, InputId, Stage,
    TranslatedShader,
};

pub(crate) struct StoredInput {
    pub stage: Stage,
    pub control: Vec<u8>,
    pub code: Vec<u8>,
    pub c1: Vec<u8>,
    pub answers: Answers,
}

pub(crate) fn store_input(
    state: &mut State,
    input: &InputId,
    control: &[u8],
    code: &[u8],
    c1: &[u8],
    answers: &Answers,
    prepared: &Prepared,
) -> Result<(), super::error::ServiceError> {
    use super::error::ServiceError;
    super::variants::remember(state, control, code, c1, answers, prepared)?;
    if state.stored_inputs.contains(input) {
        return Ok(());
    }
    if state.cache_dir.as_os_str().is_empty() {
        return Err(ServiceError::NoCache);
    }
    if 24 + identity::GS_ANS_PACKED + CONTROL_BYTES + prepared.length as usize + c1.len()
        > super::manifest::MAX_INPUT_BYTES as usize
    {
        return Err(ServiceError::PreparationFailed(
            "portable source exceeds the ingestion size contract".into(),
        ));
    }
    if request::geometry_control_get(control, &code[..prepared.length as usize], None) < 0 {
        return Err(ServiceError::PreparationFailed(
            "cannot persist malformed geometry source".into(),
        ));
    }
    let path = input_path(&state.cache_dir, input);
    if path.exists() {
        let stored = read_input(&state.cache_dir, input).ok_or_else(|| {
            ServiceError::PreparationFailed(format!("malformed captured source {}", path.display()))
        })?;
        if stored.stage != prepared.stage
            || stored.control != control
            || stored.code != code[..prepared.length as usize]
            || stored.c1 != c1
        {
            return Err(ServiceError::PreparationFailed(format!(
                "captured source identity conflict {}",
                path.display()
            )));
        }
        state.stored_inputs.insert(*input);
        return Ok(());
    }
    let bytes = encode_input(control, code, c1, answers, prepared);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            ServiceError::PreparationFailed(format!("create {}: {err}", parent.display()))
        })?;
    }
    if write_atomic(&path, &bytes) {
        state.stored_inputs.insert(*input);
        Ok(())
    } else {
        Err(ServiceError::PreparationFailed(format!(
            "persist {}",
            path.display()
        )))
    }
}

pub(crate) fn encode_input(
    control: &[u8],
    code: &[u8],
    c1: &[u8],
    answers: &Answers,
    prepared: &Prepared,
) -> Vec<u8> {
    let gs = prepared.stage == Stage::Geometry;
    let packed = if gs {
        identity::pack_geometry_answers(answers).to_vec()
    } else {
        identity::pack_legacy_answers(answers).to_vec()
    };
    let mut bytes = Vec::new();
    for word in [
        identity::IN_MAGIC,
        if gs {
            identity::GS_IN_VERSION
        } else {
            identity::IN_VERSION
        },
        prepared.stage as u32,
        prepared.length,
        prepared.c1_len,
        packed.len() as u32,
    ] {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    bytes.extend_from_slice(&packed);
    bytes.extend_from_slice(&control[..CONTROL_BYTES]);
    bytes.extend_from_slice(&code[..prepared.length as usize]);
    bytes.extend_from_slice(c1);
    bytes
}

pub(crate) fn read_input(dir: &Path, input: &InputId) -> Option<StoredInput> {
    use std::io::Read;
    let file = fs::File::open(input_path(dir, input)).ok()?;
    if file.metadata().ok()?.len() > super::manifest::MAX_INPUT_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(super::manifest::MAX_INPUT_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > super::manifest::MAX_INPUT_BYTES {
        return None;
    }
    decode_input(&bytes)
}

pub(crate) fn decode_input(bytes: &[u8]) -> Option<StoredInput> {
    if bytes.len() < 24 {
        return None;
    }
    let word = |index| read_u32(&bytes, index);
    if word(0) != Some(identity::IN_MAGIC) {
        return None;
    }
    let stage = stage_from(word(2)?)?;
    let gs = stage == Stage::Geometry;
    let version_ok = if gs {
        word(1) == Some(identity::GS_IN_VERSION)
    } else {
        word(1) == Some(identity::IN_VERSION)
    };
    let answers_size = word(5)? as usize;
    let expect = if gs {
        identity::GS_ANS_PACKED
    } else {
        identity::LEGACY_ANS_SIZE
    };
    let length = word(3)? as usize;
    let c1_len = word(4)? as usize;
    if !version_ok || answers_size != expect || c1_len > length {
        return None;
    }
    let total = 24 + answers_size + CONTROL_BYTES + length + c1_len;
    if bytes.len() != total {
        return None;
    }
    let mut at = 24;
    let answers = if gs {
        identity::unpack_geometry_answers(&bytes[at..at + answers_size])?
    } else {
        identity::unpack_legacy_answers(&bytes[at..at + answers_size])?
    };
    if gs && answers.geometry_input == crate::types::GeometryInput::None {
        return None;
    }
    at += answers_size;
    let control = bytes[at..at + CONTROL_BYTES].to_vec();
    at += CONTROL_BYTES;
    let declared = request::u32_at(&control, 0x704) as usize;
    let c1_at = request::u32_at(&control, 0x700) as usize;
    if declared != length || c1_at > length || length - c1_at != c1_len {
        return None;
    }
    let code = bytes[at..at + length].to_vec();
    at += length;
    let c1 = bytes[at..at + c1_len].to_vec();
    Some(StoredInput {
        stage,
        control,
        code,
        c1,
        answers,
    })
}

pub(crate) fn stage_from(value: u32) -> Option<Stage> {
    Some(match value {
        0 => Stage::Vertex,
        1 => Stage::TessControl,
        2 => Stage::TessEval,
        3 => Stage::Geometry,
        4 => Stage::Fragment,
        5 => Stage::Compute,
        6 => Stage::Task,
        7 => Stage::Mesh,
        _ => return None,
    })
}

pub(crate) fn input_path(dir: &Path, input: &InputId) -> PathBuf {
    dir.join("in")
        .join(format!("{}.in", identity::hex_encode(input.as_bytes())))
}

pub(crate) fn input_matches(state: &State, entry: &Entry, input: &InputId) -> bool {
    let shader = &entry.shader;
    let portable = shader.stage == Stage::Geometry
        && shader
            .geometry
            .is_some_and(|geometry| geometry.version == GEOMETRY_PASSTHROUGH_VERSION);
    let mesh = matches!(shader.stage, Stage::Task | Stage::Mesh);
    let mut requires = portable || mesh;
    let Some(stored) = read_input(&state.cache_dir, input) else {
        return !requires;
    };
    let Ok(host) = host_of(state) else {
        return !requires;
    };
    let rebuilt = request::prepare(
        stored.stage,
        &stored.control,
        &stored.code,
        &stored.c1,
        &stored.answers,
        &host,
        &state.identity,
        Some(entry.use_mask),
    );
    if mesh {
        return rebuilt.is_ok_and(|(prepared, _)| {
            entry_matches(entry, &prepared)
                && prepared.input_id == *input
                && prepared.key == shader.cache_key
        });
    }
    let tagged = stored.control.get(0x800..0x808) == Some(b"TKGSMETA".as_slice())
        || (stored.stage == Stage::Geometry
            && stored.code.len() >= 0x34
            && request::u32_at(&stored.code, 0x30) & (1 << 24) != 0);
    requires |= tagged;
    if !portable || !tagged {
        return !requires;
    }
    let Ok((prepared, _)) = rebuilt else {
        return false;
    };
    if !entry_matches(entry, &prepared) {
        return false;
    }
    if !prepared.lowered_body {
        let mut locations = 0u32;
        for i in 0..32 {
            if (prepared.geometry_skip[1 + i / 8] >> ((i % 8) * 4)) & 15 == 0 {
                locations |= 1 << i;
            }
        }
        if shader.inputs.mask & locations != locations || shader.outputs.mask != locations {
            return false;
        }
    }
    prepared.input_id == *input && prepared.key == shader.cache_key
}

pub(crate) fn load_cached_input(
    state: &mut State,
    key: &CacheKey,
    input: &InputId,
) -> Option<TranslatedShader> {
    let flags = ReflectFlags {
        require_c0: false,
        lowered_body: true,
    };
    let entry = read_pair(state, key, *input, flags)?;
    if !input_matches(state, &entry, input) {
        return None;
    }
    Some(insert(state, entry))
}

pub(crate) fn resolve_identity(paths: &ServicePaths) -> [u8; 32] {
    if let Some(text) = &paths.identity {
        if let Some(bytes) = identity::parse_hex32(text) {
            return bytes;
        }
        return crate::sha256::sha256(text.as_bytes());
    }
    let id_path = paths.translator.with_extension("id");
    if let Ok(text) = fs::read_to_string(&id_path) {
        if let Some(bytes) = identity::parse_hex32(&text) {
            return bytes;
        }
    }
    if let Ok(executable) = fs::read(&paths.translator) {
        return crate::sha256::sha256(&executable);
    }
    [0; 32]
}
