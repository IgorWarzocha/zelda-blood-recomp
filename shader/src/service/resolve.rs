//! Turn a request into a cached shader or a translation.

use super::error::ServiceError;
use super::fail::{count, map_prepare};
use super::pair::{read_pair, recall_use};
use super::state::{Entry, State};
use super::translate::translate;
use crate::identity::{self, UseMask};
use crate::reflect::ReflectFlags;
use crate::request::{self, HostState, PrepareError, Prepared};
use crate::types::{ShaderRequest, Stage, TranslatedShader};

pub(crate) enum Outcome {
    Fresh(TranslatedShader),
    Hit(TranslatedShader),
}

impl Outcome {
    pub(crate) fn with_variant(mut self, variant: [u8; 32]) -> Self {
        match &mut self {
            Self::Fresh(shader) | Self::Hit(shader) => shader.source_variant = variant,
        }
        self
    }
    pub(crate) fn shader(self) -> TranslatedShader {
        match self {
            Self::Fresh(shader) | Self::Hit(shader) => shader,
        }
    }
}

pub(crate) fn resolve(
    state: &mut State,
    request: &ShaderRequest<'_>,
) -> Result<Outcome, ServiceError> {
    let (prepared, c1) = prepare_in(state, request)?;
    let variant = super::variants::remember(
        state,
        request.control,
        request.code,
        &c1,
        request.answers,
        &prepared,
    )?;
    resolve_prepared(state, request, prepared, c1).map(|outcome| outcome.with_variant(variant))
}

pub(crate) fn resolve_prepared(
    state: &mut State,
    request: &ShaderRequest<'_>,
    prepared: Prepared,
    c1: Vec<u8>,
) -> Result<Outcome, ServiceError> {
    if let Some(shader) = lookup(state, &prepared, true)? {
        super::input::store_input(
            state,
            &shader.input_id,
            request.control,
            request.code,
            &c1,
            request.answers,
            &prepared,
        )?;
        return Ok(Outcome::Hit(shader));
    }
    if state.failed.contains(&prepared.key) {
        return Err(ServiceError::TranslationFailed("cached failure".into()));
    }
    if state.cache_dir.as_os_str().is_empty() {
        return Err(ServiceError::NoCache);
    }
    state.queue.retain(|job| job.prepared.key != prepared.key);
    let length = prepared.length as usize;
    translate(
        state,
        &prepared,
        request.control,
        &request.code[..length],
        &c1,
        request.answers,
    )
}

pub(crate) fn prepare_in(
    state: &mut State,
    request: &ShaderRequest<'_>,
) -> Result<(Prepared, Vec<u8>), ServiceError> {
    let host = host_of(state)?;
    let identity = state.identity;
    let (mut prepared, c1) = prepare_map(request, &host, &identity, None)
        .map_err(|err| count(state, map_prepare(err)))?;
    if let Some(mask) = recall_use(state, &prepared.code_hash) {
        // Preparation already validated and hashed these exact source bytes.
        // A recalled use mask changes only the final input/cache identity.
        prepared.input_id = identity::input_id(
            &prepared.code_hash,
            &identity::mask_answers(request.answers, &mask),
        );
        prepared.key = identity::cache_key(&identity, &prepared.input_id);
        prepared.final_key = true;
    }
    Ok((prepared, c1))
}

pub(crate) fn prepare_map(
    request: &ShaderRequest<'_>,
    host: &HostState,
    identity: &[u8; 32],
    known: Option<UseMask>,
) -> Result<(Prepared, Vec<u8>), PrepareError> {
    request::prepare(
        request.stage,
        request.control,
        request.code,
        request.c1,
        request.answers,
        host,
        identity,
        known,
    )
}

pub(crate) fn host_of(state: &State) -> Result<HostState, ServiceError> {
    if let Some(err) = &state.host_fault {
        return Err(err.clone());
    }
    Ok(HostState {
        caps: state.host.ok_or(ServiceError::HostUnset)?,
        geometry_subgroup: state.geometry_subgroup,
        matrix_max_shared: state.matrix_max_shared.unwrap_or(0),
    })
}

pub(crate) fn lookup(
    state: &mut State,
    prepared: &Prepared,
    read_disk: bool,
) -> Result<Option<TranslatedShader>, ServiceError> {
    if let Some(shader) = memory_hit(state, prepared)? {
        return Ok(Some(shader));
    }
    if read_disk && prepared.final_key {
        return Ok(disk_hit(state, prepared));
    }
    Ok(None)
}

pub(crate) fn memory_hit(
    state: &mut State,
    prepared: &Prepared,
) -> Result<Option<TranslatedShader>, ServiceError> {
    match state.cache.get(&prepared.key) {
        None => Ok(None),
        Some(entry) if entry_matches(entry, prepared) => Ok(Some(entry.shader.clone())),
        Some(_) => Err(count(state, ServiceError::CacheConflict)),
    }
}

pub(crate) fn disk_hit(state: &mut State, prepared: &Prepared) -> Option<TranslatedShader> {
    let entry = read_pair(
        state,
        &prepared.key,
        prepared.input_id,
        reflect_flags(prepared),
    )?;
    if !entry_matches(&entry, prepared) {
        return None;
    }
    Some(insert(state, entry))
}

pub(crate) fn reflect_flags(prepared: &Prepared) -> ReflectFlags {
    ReflectFlags {
        require_c0: prepared.require_c0,
        lowered_body: prepared.lowered_body,
    }
}

pub(crate) fn entry_matches(entry: &Entry, prepared: &Prepared) -> bool {
    if entry.shader.stage != prepared.stage || entry.shader.mesh != prepared.mesh {
        return false;
    }
    if prepared.stage != Stage::Geometry {
        return true;
    }
    entry.shader.geometry == prepared.geometry
        && entry.geometry_source_passthrough == prepared.geometry_source_passthrough
        && entry.geometry_skip == prepared.geometry_skip
}

pub(crate) fn insert(state: &mut State, entry: Entry) -> TranslatedShader {
    let key = entry.shader.cache_key;
    state.activity = true;
    state.cache.entry(key).or_insert(entry).shader.clone()
}
