//! Bounded batches use the SAME request/translator workers as live execution.
//! Only source migration/rebasing is owner-thread work; compiler jobs release
//! the service lock. Queue windows bound source memory, not readiness coverage.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::error::{AsyncLookup, ServiceError};
use super::input::StoredInput;
use super::state::{Shared, lock};
use crate::types::{CacheKey, InputId, ShaderRequest, TranslatedShader};

pub(crate) enum Dependency<'a> {
    Input(InputId),
    Variant([u8; 32]),
    Request(ShaderRequest<'a>),
}

enum Source<'a> {
    Captured(StoredInput),
    Live(ShaderRequest<'a>),
}

struct Pending<'a> {
    index: usize,
    source: Source<'a>,
    ticket: CacheKey,
}

fn request<'a>(source: &'a Source<'_>) -> ShaderRequest<'a> {
    let Source::Captured(source) = source else {
        let Source::Live(r) = source else {
            unreachable!()
        };
        return ShaderRequest {
            stage: r.stage,
            control: r.control,
            code: r.code,
            c1: r.c1,
            answers: r.answers,
        };
    };
    ShaderRequest {
        stage: source.stage,
        control: &source.control,
        code: &source.code,
        c1: &source.c1,
        answers: &source.answers,
    }
}

fn source<'a>(
    shared: &Arc<Shared>,
    dependency: Dependency<'a>,
) -> Result<Source<'a>, ServiceError> {
    if let Dependency::Request(source) = dependency {
        return Ok(Source::Live(source));
    }
    let mut state = lock(shared);
    let mut source = match dependency {
        Dependency::Input(id) => {
            super::input::read_input(&state.cache_dir, &id).ok_or_else(|| {
                ServiceError::PreparationFailed(format!(
                    "missing/malformed source {}",
                    crate::identity::hex_encode(id.as_bytes())
                ))
            })?
        }
        Dependency::Variant(id) => super::variants::read(&state.cache_dir, &id)?,
        Dependency::Request(_) => unreachable!(),
    };
    super::rebase::input(&mut state, &mut source)?;
    Ok(Source::Captured(source))
}

pub(crate) fn run(
    shared: &Arc<Shared>,
    dependencies: Vec<Dependency<'_>>,
    startup: bool,
    progress: &mut dyn FnMut(usize, usize) -> Result<(), ServiceError>,
) -> Result<Vec<TranslatedShader>, ServiceError> {
    let result = batch(shared, dependencies, startup, progress);
    if result.is_err() {
        super::translate::stop_workers(shared, true, false);
    }
    result
}

fn batch(
    shared: &Arc<Shared>,
    dependencies: Vec<Dependency<'_>>,
    startup: bool,
    progress: &mut dyn FnMut(usize, usize) -> Result<(), ServiceError>,
) -> Result<Vec<TranslatedShader>, ServiceError> {
    let started = Instant::now();
    let total = dependencies.len();
    let translated = {
        let mut state = lock(shared);
        super::resolve::host_of(&state)?;
        if startup {
            super::migration::run(&mut state)?;
            super::rebase::index(&mut state)?;
            state.preparing = true;
        }
        state.translated
    };
    let limit = super::translate::worker_limit(startup);
    let window = limit * 4;
    let mut announced = startup;
    if announced {
        eprintln!(
            "shader: preparing dependencies={total} workers_limit={limit} inflight_limit={window} phase=startup original sources/full answers/current identity"
        );
    }
    progress(0, total)?;
    let mut unread = dependencies.into_iter().enumerate();
    let mut pending = VecDeque::new();
    let mut results = (0..total).map(|_| None).collect::<Vec<_>>();
    let mut completed = 0;
    let mut exhausted = false;
    let mut pulse = Instant::now();
    while !exhausted || !pending.is_empty() {
        while !exhausted && pending.len() < window {
            let Some((index, dependency)) = unread.next() else {
                exhausted = true;
                break;
            };
            let source = source(shared, dependency)?;
            let (result, ticket) = super::lookup::enqueue_tracked(shared, &request(&source))?;
            match result {
                AsyncLookup::Ready(shader) => {
                    results[index] = Some(shader);
                    completed += 1;
                    progress(completed, total)?;
                }
                AsyncLookup::Pending => {
                    if !announced {
                        eprintln!(
                            "shader: runtime independent stage batch dependencies={total} workers_limit={limit}"
                        );
                        announced = true;
                    }
                    pending.push_back(Pending {
                        index,
                        source,
                        ticket,
                    });
                }
            }
            if pulse.elapsed() >= Duration::from_millis(100) {
                progress(completed, total)?;
                pulse = Instant::now();
            }
        }
        let mut advanced = false;
        for _ in 0..pending.len() {
            let mut item = pending.pop_front().unwrap();
            let finished = super::lookup::ticket_finished(&lock(shared), &item.ticket)?;
            if finished {
                let (result, ticket) =
                    super::lookup::enqueue_tracked(shared, &request(&item.source))?;
                match result {
                    AsyncLookup::Ready(shader) => {
                        results[item.index] = Some(shader);
                        completed += 1;
                        advanced = true;
                        progress(completed, total)?;
                        continue;
                    }
                    AsyncLookup::Pending => item.ticket = ticket,
                }
            }
            pending.push_back(item);
        }
        if pulse.elapsed() >= Duration::from_millis(100) {
            progress(completed, total)?;
            pulse = Instant::now();
        }
        if !advanced && !pending.is_empty() {
            let state = lock(shared);
            // Completion tickets avoid re-hashing large code on every UI pulse.
            if pending
                .iter()
                .any(|p| state.waits.get(&p.ticket).is_some_and(|w| !w.failed))
            {
                drop(
                    shared
                        .done
                        .wait_timeout(state, Duration::from_millis(25))
                        .unwrap_or_else(|e| e.into_inner()),
                );
            }
        }
    }
    let state = lock(shared);
    if announced {
        eprintln!(
            "shader: sources prepared completed={completed} total={total} translated={} workers={} elapsed_ms={}; native pipeline preparation still required",
            state.translated - translated,
            state.workers.len(),
            started.elapsed().as_millis()
        );
    }
    results
        .into_iter()
        .map(|result| {
            result.ok_or_else(|| {
                ServiceError::PreparationFailed("incomplete shader batch; NOT ready".into())
            })
        })
        .collect()
}
