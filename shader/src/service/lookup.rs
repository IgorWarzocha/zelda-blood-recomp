//! Background queue and lookup by input id.

use super::error::{AsyncLookup, ServiceError};
use super::input::{input_matches, load_cached_input};
use super::resolve::{lookup, prepare_in};
use std::sync::Arc;

use super::state::{Job, Shared, State, Wait, lock};
use super::translate::ensure_worker;
use crate::identity;
use crate::types::{CacheKey, InputId, ShaderRequest, TranslatedShader};

pub(crate) fn enqueue(
    shared: &Arc<Shared>,
    request: &ShaderRequest<'_>,
) -> Result<AsyncLookup, ServiceError> {
    enqueue_tracked(shared, request).map(|(result, _)| result)
}

pub(crate) fn enqueue_tracked(
    shared: &Arc<Shared>,
    request: &ShaderRequest<'_>,
) -> Result<(AsyncLookup, CacheKey), ServiceError> {
    let mut state = lock(shared);
    let (prepared, c1) = prepare_in(&mut state, request)?;
    let variant = super::variants::remember(
        &mut state,
        request.control,
        request.code,
        &c1,
        request.answers,
        &prepared,
    )?;
    // In-memory hits are short owner operations. Disk/reflection validation
    // belongs to independent workers too, not the global request lock.
    if let Some(mut shader) = lookup(&mut state, &prepared, false)? {
        super::input::store_input(
            &mut state,
            &shader.input_id,
            request.control,
            request.code,
            &c1,
            request.answers,
            &prepared,
        )?;
        shader.source_variant = variant;
        return Ok((AsyncLookup::Ready(shader), prepared.key));
    }
    if state.failed.contains(&prepared.key) {
        return Err(ServiceError::TranslationFailed("cached failure".into()));
    }
    if state.cache_dir.as_os_str().is_empty() {
        return Err(ServiceError::NoCache);
    }
    if let Some(wait) = state.waits.get(&prepared.key) {
        return if wait.failed {
            Err(ServiceError::TranslationFailed("cached failure".into()))
        } else {
            Ok((AsyncLookup::Pending, prepared.key))
        };
    }
    if !ensure_worker(shared, &mut state) {
        return Err(ServiceError::TranslationFailed(
            "cannot start shader translator workers".into(),
        ));
    }
    let length = prepared.length as usize;
    state.waits.insert(prepared.key, Wait { failed: false });
    state.activity = true;
    state.queue.push_back(Job {
        ticket: prepared.key,
        control: request.control.to_vec(),
        code: request.code[..length].to_vec(),
        c1,
        answers: *request.answers,
        prepared,
    });
    shared.work.notify_all();
    Ok((AsyncLookup::Pending, prepared.key))
}

pub(crate) fn promote_ticket(shared: &Arc<Shared>, key: CacheKey) -> Result<(), ServiceError> {
    let mut state = lock(shared);
    if let Some(pos) = state.queue.iter().position(|job| job.ticket == key) {
        if let Some(job) = state.queue.remove(pos) {
            state.queue.push_front(job);
        }
    }
    while state.waits.get(&key).is_some_and(|wait| !wait.failed) {
        state = shared
            .done
            .wait(state)
            .unwrap_or_else(|err| err.into_inner());
    }
    let failed = state.waits.get(&key).is_some_and(|wait| wait.failed);
    if failed {
        Err(ServiceError::TranslationFailed("cached failure".into()))
    } else {
        Ok(())
    }
}

pub(crate) fn ticket_finished(state: &State, key: &CacheKey) -> Result<bool, ServiceError> {
    match state.waits.get(key) {
        None => Ok(true),
        Some(wait) if wait.failed => Err(ServiceError::TranslationFailed(format!(
            "shader dependency failed {}",
            identity::hex_encode(key.as_bytes())
        ))),
        Some(_) => Ok(false),
    }
}

pub(crate) fn by_input(
    state: &mut State,
    id: InputId,
) -> Result<Option<TranslatedShader>, ServiceError> {
    if state.cache_dir.as_os_str().is_empty() {
        return Ok(None);
    }
    let key = identity::cache_key(&state.identity, &id);
    if let Some(entry) = state.cache.get(&key) {
        return Ok(input_matches(state, entry, &id).then(|| entry.shader.clone()));
    }
    if let Some(shader) = load_cached_input(state, &key, &id) {
        return Ok(Some(shader));
    }
    Ok(None)
}
