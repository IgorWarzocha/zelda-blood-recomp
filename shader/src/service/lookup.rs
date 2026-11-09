//! Background queue and lookup by input id.

use super::error::{AsyncLookup, ServiceError};
use super::input::{input_matches, load_cached_input, read_input};
use super::resolve::{lookup, prepare_in, resolve, resolve_prepared};
use std::sync::Arc;

use super::state::{Job, Shared, State, Wait, lock};
use super::translate::ensure_worker;
use crate::identity;
use crate::types::{InputId, ShaderRequest, TranslatedShader};

pub(crate) fn enqueue(
    shared: &Arc<Shared>,
    request: &ShaderRequest<'_>,
) -> Result<AsyncLookup, ServiceError> {
    let mut state = lock(shared);
    let (prepared, c1) = prepare_in(&mut state, request)?;
    if let Some(shader) = lookup(&mut state, &prepared, true)? {
        return Ok(AsyncLookup::Ready(shader));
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
            Ok(AsyncLookup::Pending)
        };
    }
    if !ensure_worker(shared, &mut state) {
        return resolve_prepared(&mut state, request, prepared, c1)
            .map(|outcome| AsyncLookup::Ready(outcome.shader()));
    }
    let length = prepared.length as usize;
    state.waits.insert(prepared.key, Wait { failed: false });
    state.queue.push_back(Job {
        control: request.control.to_vec(),
        code: request.code[..length].to_vec(),
        c1,
        answers: *request.answers,
        prepared,
    });
    shared.work.notify_one();
    Ok(AsyncLookup::Pending)
}

pub(crate) fn promote(
    shared: &Arc<Shared>,
    request: &ShaderRequest<'_>,
) -> Result<(), ServiceError> {
    let mut state = lock(shared);
    let (prepared, _) = prepare_in(&mut state, request)?;
    if let Some(pos) = state
        .queue
        .iter()
        .position(|job| job.prepared.key == prepared.key)
    {
        if let Some(job) = state.queue.remove(pos) {
            state.queue.push_front(job);
        }
    }
    while state
        .waits
        .get(&prepared.key)
        .is_some_and(|wait| !wait.failed)
    {
        state = shared
            .done
            .wait(state)
            .unwrap_or_else(|err| err.into_inner());
    }
    let failed = state
        .waits
        .get(&prepared.key)
        .is_some_and(|wait| wait.failed);
    if failed {
        Err(ServiceError::TranslationFailed("cached failure".into()))
    } else {
        Ok(())
    }
}

pub(crate) fn by_input(
    state: &mut State,
    id: InputId,
    translate: bool,
) -> Result<Option<TranslatedShader>, ServiceError> {
    if translate && state.host.is_none() {
        return Err(ServiceError::HostUnset);
    }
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
    if !translate {
        return Ok(None);
    }
    let Some(stored) = read_input(&state.cache_dir, &id) else {
        return Ok(None);
    };
    let request = ShaderRequest {
        stage: stored.stage,
        control: &stored.control,
        code: &stored.code,
        c1: &stored.c1,
        answers: &stored.answers,
    };
    match resolve(state, &request) {
        Ok(outcome) => {
            let shader = outcome.shader();
            Ok((shader.input_id == id).then_some(shader))
        }
        Err(err) => Err(err),
    }
}
