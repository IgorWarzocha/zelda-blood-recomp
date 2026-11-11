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
        if prepared.source_only {
            if let Some((_, fact)) = reply.split_once("RuntimeSpecializationRequiredException: ") {
                return Err(ServiceError::RuntimeSpecializationRequired(fact.to_owned()));
            }
        }
        return Err(fail_key(state, key, ServiceError::TranslationFailed(reply)));
    }
    let Some(mut entry) = read_pair(state, &key, prepared.input_id, reflect_flags(prepared)) else {
        return Err(fail_key(state, key, ServiceError::MalformedOutput));
    };
    if !entry_matches(&entry, prepared) {
        return Err(fail_key(state, key, ServiceError::MalformedOutput));
    }
    if prepared.source_only
        && (entry.use_mask.slots != 0 || entry.use_mask.attrs != 0 || entry.use_mask.fouts != 0)
    {
        let _ = fs::remove_file(pair_path(&state.cache_dir, &key, "spv"));
        let _ = fs::remove_file(pair_path(&state.cache_dir, &key, "res.json"));
        return Err(ServiceError::RuntimeSpecializationRequired(
            "compiler output retains binding-dependent answer fields".into(),
        ));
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
    if !prepared.source_only {
        // Archive-only artifacts have no encountered full-binding recipe.
        // Their checked source admission is separate from captured .in/variants,
        // so the captured warmup cannot grow an unbounded all-asset SPIR-V Vec.
        store_input(
            state,
            &entry.shader.input_id,
            control,
            code,
            c1,
            answers,
            prepared,
        )?;
    }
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
    if state.shutdown {
        return false;
    }
    let limit = worker_limit(state.preparing);
    let previous = state.workers.len();
    while state.workers.len() < limit {
        let compiler = state.compiler();
        let cancel = compiler.lowerer.cancellation();
        let shared = Arc::clone(shared);
        let epoch = state.worker_epoch;
        let index = state.workers.len();
        match std::thread::Builder::new()
            .name(format!("shader-xlate-{index}"))
            .spawn(move || worker(shared, epoch, compiler))
        {
            Ok(handle) => {
                state.workers.push(handle);
                state.worker_cancels.push(cancel);
            }
            Err(err) => {
                eprintln!(
                    "shader: translator pool thread creation failed workers={} requested={limit}: {err}",
                    state.workers.len()
                );
                break;
            }
        }
    }
    if state.workers.len() != previous {
        eprintln!(
            "shader: translator pool workers={} phase={} distinct final keys parallel; unknown same-code identities learned serially",
            state.workers.len(),
            if state.preparing {
                "preparing"
            } else {
                "runtime"
            }
        );
    }
    !state.workers.is_empty()
}

pub(crate) fn worker_limit(preparing: bool) -> usize {
    std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(if preparing { 6 } else { 4 })
}

fn worker(shared: Arc<Shared>, epoch: u64, mut compiler: State) {
    loop {
        let job = {
            let mut state = lock(&shared);
            loop {
                if state.shutdown || state.worker_epoch != epoch {
                    return;
                }
                // Learn once, then expose independent specializations of the
                // same code too. Original completion tickets stay immutable.
                if state.queue.iter().any(|job| {
                    !job.prepared.source_only
                        && !job.prepared.final_key
                        && state.uses.contains_key(&job.prepared.code_hash)
                }) {
                    let masks = state.uses.clone();
                    let identity = state.identity;
                    for job in &mut state.queue {
                        if !job.prepared.source_only && !job.prepared.final_key {
                            if let Some(mask) = masks.get(&job.prepared.code_hash) {
                                job.prepared.input_id = identity::input_id(
                                    &job.prepared.code_hash,
                                    &identity::mask_answers(&job.answers, mask),
                                );
                                job.prepared.key =
                                    identity::cache_key(&identity, &job.prepared.input_id);
                                job.prepared.final_key = true;
                            }
                        }
                    }
                }
                if let Some(index) = state.queue.iter().position(|job| {
                    if job.prepared.final_key {
                        !state.learning_codes.contains(&job.prepared.code_hash)
                            && !state.active_jobs.contains(&job.prepared.key)
                    } else {
                        !state.busy_codes.contains_key(&job.prepared.code_hash)
                    }
                }) {
                    let job = state.queue.remove(index).unwrap();
                    *state.busy_codes.entry(job.prepared.code_hash).or_default() += 1;
                    if !job.prepared.final_key {
                        state.learning_codes.insert(job.prepared.code_hash);
                    }
                    state.active_jobs.insert(job.prepared.key);
                    // A worker resolves this code only. Copying the complete
                    // all-world use map per job turns source preparation quadratic.
                    compiler.uses.clear();
                    if !job.prepared.source_only {
                        if let Some(mask) = state.uses.get(&job.prepared.code_hash) {
                            compiler.uses.insert(job.prepared.code_hash, *mask);
                        }
                    }
                    break job;
                }
                state = shared
                    .work
                    .wait(state)
                    .unwrap_or_else(|err| err.into_inner());
            }
        };
        let key = job.prepared.key;
        let ticket = job.ticket;
        let request = crate::types::ShaderRequest {
            stage: job.prepared.stage,
            control: &job.control,
            code: &job.code,
            c1: &job.c1,
            answers: &job.answers,
        };
        // All compiler process I/O, optimization, reflection validation and
        // request-local persistence happen WITHOUT the service's global mutex.
        // Re-resolve after earlier same-code jobs may have learned a use mask.
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if job.prepared.source_only {
                translate(
                    &mut compiler,
                    &job.prepared,
                    request.control,
                    request.code,
                    request.c1,
                    request.answers,
                )
            } else {
                super::resolve::resolve(&mut compiler, &request)
            }
        }))
        .unwrap_or_else(|_| {
            Err(ServiceError::TranslationFailed(
                "shader compiler worker panicked".into(),
            ))
        });
        let mut state = lock(&shared);
        if let Some(count) = state.busy_codes.get_mut(&job.prepared.code_hash) {
            *count -= 1;
            if *count == 0 {
                state.busy_codes.remove(&job.prepared.code_hash);
            }
        }
        if !job.prepared.final_key {
            state.learning_codes.remove(&job.prepared.code_hash);
        }
        state.active_jobs.remove(&key);
        if state.worker_epoch == epoch && !state.shutdown {
            state.merge_compiler(&mut compiler);
            if job.prepared.source_only {
                let result = match outcome {
                    Ok(outcome) => {
                        let shader = outcome.shader();
                        super::archive::ArchiveResult::Ready {
                            key: shader.cache_key,
                            input: shader.input_id,
                        }
                    }
                    Err(ServiceError::RuntimeSpecializationRequired(fact)) => {
                        super::archive::ArchiveResult::Deferred(fact)
                    }
                    Err(
                        error @ (ServiceError::TranslationFailed(_) | ServiceError::BadProgram(_)),
                    ) => super::archive::ArchiveResult::Unsupported(format!("{error:?}")),
                    Err(error) => super::archive::ArchiveResult::Failed(error),
                };
                state.failed.remove(&key);
                state.waits.remove(&ticket);
                state.archive_results.insert(ticket, result);
                shared.done.notify_all();
                shared.work.notify_all();
                continue;
            }
            match outcome {
                Ok(_) => {
                    state.waits.remove(&ticket);
                    state.async_done += 1;
                }
                Err(err) => {
                    eprintln!(
                        "shader: worker failed key={} error={err:?}",
                        identity::hex_encode(key.as_bytes())
                    );
                    state.failed.insert(key);
                    if let Some(wait) = state.waits.get_mut(&ticket) {
                        wait.failed = true;
                    }
                }
            }
        }
        shared.done.notify_all();
        shared.work.notify_all();
    }
}

pub(crate) fn stop_workers(shared: &Arc<Shared>, cancel: bool, shutdown: bool) {
    let (workers, cancels, tickets) = {
        let mut state = lock(shared);
        if !cancel && !shutdown {
            while !state.queue.is_empty() || !state.active_jobs.is_empty() {
                state = shared.done.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        }
        state.shutdown |= shutdown;
        state.worker_epoch += 1;
        state.preparing = false;
        let tickets = if cancel || shutdown {
            state.queue.clear();
            state
                .waits
                .iter_mut()
                .filter_map(|(key, wait)| {
                    if !wait.failed {
                        wait.failed = true;
                        Some(*key)
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        shared.work.notify_all();
        shared.done.notify_all();
        (
            std::mem::take(&mut state.workers),
            std::mem::take(&mut state.worker_cancels),
            tickets,
        )
    };
    if cancel || shutdown {
        for child in &cancels {
            child.cancel();
        }
    }
    let count = workers.len();
    for worker in workers {
        let _ = worker.join();
    }
    let mut state = lock(shared);
    for key in tickets {
        if !state.failed.contains(&key) {
            state.waits.remove(&key);
        }
    }
    if count != 0 {
        eprintln!(
            "shader: translator pool released workers={count} cancelled={cancel}; compiler heaps/processes reclaimed"
        );
    }
}
