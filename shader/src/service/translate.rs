//! Run one request through `totk_xlate --serve` and rename the provisional key.

use std::fs;
use std::sync::Arc;

use super::error::ServiceError;
use super::fail::{count, fail_key, map_prepare};
use super::input::store_input;
use super::pair::{pair_path, path_text, read_pair, rename_pair, write_use};
use super::resolve::{Outcome, entry_matches, host_of, insert, memory_hit, reflect_flags};
use super::state::{Shared, State, lock};
use crate::identity;
use crate::request::{self, Prepared};
use crate::types::Answers;

pub(crate) fn translate(
    state: &mut State,
    prepared: &Prepared,
    control: &[u8],
    code: &[u8],
    c1: &[u8],
    answers: &Answers,
) -> Result<Outcome, ServiceError> {
    if let Some(shader) = memory_hit(state, prepared)? {
        state.waits.remove(&prepared.key);
        return Ok(Outcome::Hit(shader));
    }
    if state.failed.contains(&prepared.key) {
        return Err(ServiceError::TranslationFailed("cached failure".into()));
    }
    let key = prepared.key;
    let hex = identity::hex_encode(key.as_bytes());
    if fs::create_dir_all(&state.cache_dir).is_err() {
        return Err(count(state, ServiceError::NoCache));
    }
    let code_path = state.cache_dir.join(format!("{hex}.code"));
    let bytes = &code[prepared.skip as usize..];
    if fs::write(&code_path, bytes).is_err() {
        return Err(fail_key(
            state,
            key,
            ServiceError::TranslationFailed("cannot write the code file".into()),
        ));
    }
    let host = match host_of(state) {
        Ok(host) => host,
        Err(err) => {
            let _ = fs::remove_file(&code_path);
            return Err(err);
        }
    };
    let cache_dir = path_text(&state.cache_dir);
    let code_text = path_text(&code_path);
    let line = match request::translation_line(
        prepared, &code_text, c1, answers, control, &cache_dir, &host,
    ) {
        Ok(line) => line,
        Err(err) => {
            let _ = fs::remove_file(&code_path);
            return Err(count(state, map_prepare(err)));
        }
    };
    state.activity = true;
    let started = std::time::Instant::now();
    eprintln!(
        "shader: SPIR-V translation start key={hex} stage={:?} bytes={:#x}",
        prepared.stage, prepared.length
    );
    let reply = state.lowerer.exchange(&line);
    eprintln!(
        "shader: SPIR-V translator reply key={hex} elapsed_ms={} transport_ok={}",
        started.elapsed().as_millis(),
        reply.is_ok()
    );
    let _ = fs::remove_file(&code_path);
    let reply = match reply {
        Ok(reply) => reply,
        Err(()) => return Err(fail_key(state, key, ServiceError::TranslatorUnavailable)),
    };
    if !reply.starts_with("ok ") {
        let _ = fs::remove_file(pair_path(&state.cache_dir, &key, "spv"));
        let _ = fs::remove_file(pair_path(&state.cache_dir, &key, "res.json"));
        return Err(fail_key(state, key, ServiceError::TranslationFailed(reply)));
    }
    let Some(mut entry) = read_pair(state, &key, prepared.input_id, reflect_flags(prepared)) else {
        return Err(fail_key(state, key, ServiceError::MalformedOutput));
    };
    if !entry_matches(&entry, prepared) {
        return Err(fail_key(state, key, ServiceError::MalformedOutput));
    }
    if !prepared.final_key {
        let mask = entry.use_mask;
        let input =
            identity::input_id(&prepared.code_hash, &identity::mask_answers(answers, &mask));
        let final_key = identity::cache_key(&state.identity, &input);
        let moved = rename_pair(&state.cache_dir, &key, &final_key);
        if moved {
            write_use(state, &prepared.code_hash, mask);
        } else {
            let _ = fs::remove_file(pair_path(&state.cache_dir, &key, "spv"));
            let _ = fs::remove_file(pair_path(&state.cache_dir, &key, "res.json"));
        }
        state.uses.insert(prepared.code_hash, mask);
        entry.shader.cache_key = final_key;
        entry.shader.input_id = input;
    }
    store_input(
        state,
        &entry.shader.input_id,
        control,
        code,
        c1,
        answers,
        prepared,
    );
    state.translated += 1;
    eprintln!(
        "shader: SPIR-V validated key={hex} words={} elapsed_ms={}",
        entry.shader.spirv.len(),
        started.elapsed().as_millis()
    );
    state.waits.remove(&key);
    Ok(Outcome::Fresh(insert(state, entry)))
}

pub(crate) fn ensure_worker(shared: &Arc<Shared>, state: &mut State) -> bool {
    if state.worker.is_some() {
        return true;
    }
    if state.shutdown {
        return false;
    }
    let shared = Arc::clone(shared);
    match std::thread::Builder::new()
        .name("shader-xlate".into())
        .spawn(move || worker(shared))
    {
        Ok(handle) => {
            state.worker = Some(handle);
            true
        }
        Err(_) => false,
    }
}

pub(crate) fn worker(shared: Arc<Shared>) {
    loop {
        let job = {
            let mut state = lock(&shared);
            while state.queue.is_empty() && !state.shutdown {
                state = shared
                    .work
                    .wait(state)
                    .unwrap_or_else(|err| err.into_inner());
            }
            if state.shutdown {
                return;
            }
            state.queue.pop_front()
        };
        let Some(job) = job else {
            continue;
        };
        let key = job.prepared.key;
        let mut state = lock(&shared);
        let outcome = translate(
            &mut state,
            &job.prepared,
            &job.control,
            &job.code,
            &job.c1,
            &job.answers,
        );
        match outcome {
            Ok(_) => {
                state.waits.remove(&key);
                state.async_done += 1;
            }
            Err(_) => {
                if let Some(wait) = state.waits.get_mut(&key) {
                    wait.failed = true;
                }
            }
        }
        shared.done.notify_all();
    }
}
