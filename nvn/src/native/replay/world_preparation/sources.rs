//! Independent source and typed-recipe workers stream products to the owner.
use super::*;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

pub(super) struct Sources {
    pub compilers: Vec<n::Compiler>,
    pub typed: usize,
    pub unavailable: usize,
}

pub(super) enum Event {
    Variant(ComputeVariant),
    Progress(super::super::preparation::SourceProgress),
}

enum Outcome {
    Compute(ComputeVariant),
    Typed,
    Unavailable(String),
}

pub(super) fn compile(
    root: &Path,
    digests: &[[u8; 32]],
    recipes: &[native_shader::recipes::Recipe],
    caps: vk::NativeCapabilities,
    fault_source: Option<[u8; 32]>,
    template: n::Compiler,
    mut consume: impl FnMut(Event) -> Result<(), Error>,
) -> Result<Sources, Error> {
    let mut sources = Sources {
        compilers: Vec::new(),
        typed: 0,
        unavailable: 0,
    };
    let total = digests.len() + recipes.len();
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(12)
        .min(total);
    if workers == 0 {
        return Ok(sources);
    }
    let next = AtomicUsize::new(0);
    let active = AtomicUsize::new(0);
    let cancel = AtomicBool::new(false);
    let (tx, rx) = mpsc::sync_channel(workers * 2);
    let started = Instant::now();
    eprintln!(
        "nvn: original Ampere source compilation workers={workers} sources={} typed_recipes={} compiler=independent driver=streamed",
        digests.len(),
        recipes.len()
    );
    consume(Event::Progress(super::super::preparation::SourceProgress {
        examined: 0,
        total: digests.len(),
        typed_done: 0,
        typed_total: recipes.len(),
        active: 0,
    }))?;
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for worker in 0..workers {
            let tx = tx.clone();
            let next = &next;
            let cancel = &cancel;
            let active = &active;
            let mut compiler = template.fork_worker();
            handles.push(scope.spawn(move || {
                let mut jobs = 0;
                let mut emitted = 0;
                while !cancel.load(Ordering::Acquire) {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    if index >= total { break; }
                    active.fetch_add(1, Ordering::AcqRel);
                    // Actual typed requests enter first, not after every archive source joins.
                    let (digest, result) = if let Some(recipe) = recipes.get(index) {
                        let begin = Instant::now();
                        eprintln!("nvn: known native compute begin worker={worker} recipe={index} source={:02x?}", recipe.identity);
                        let result = variants::compile(root, recipe, caps, fault_source, &mut compiler).map(Outcome::Compute);
                        eprintln!("nvn: known native compute end worker={worker} recipe={index} source={:02x?} success={} elapsed_ms={}", recipe.identity, result.is_ok(), begin.elapsed().as_millis());
                        (recipe.identity, result)
                    } else {
                        let digest = digests[index - recipes.len()];
                        (digest, compile_one(root, &digest, caps, &mut compiler))
                    };
                    active.fetch_sub(1, Ordering::AcqRel);
                    jobs += 1;
                    emitted += usize::from(matches!(&result, Ok(Outcome::Compute(_))));
                    if tx.send((index, digest, result)).is_err() { break; }
                }
                let eligibility = compiler.archive_progress();
                eprintln!("nvn: original Ampere source compiler worker={worker} jobs={jobs} compute_artifacts={emitted} eligibility_hits={} analyzed={} elapsed_ms={}", eligibility.cache_hits, eligibility.analyzed, started.elapsed().as_millis());
                compiler
            }));
        }
        drop(tx);
        let mut failure = None;
        let mut ready = 0;
        let mut known_ready = 0;
        let mut emitted = 0;
        let mut heartbeat = Instant::now();
        // Continue draining on every failure so a blocked sender can always join.
        loop {
            let received = rx.recv_timeout(Duration::from_millis(100));
            let event = match received {
                Ok((index, digest, result)) => {
                    if failure.is_some() {
                        continue;
                    }
                    let known = index < recipes.len();
                    if known {
                        known_ready += 1;
                    } else {
                        ready += 1;
                    }
                    match result {
                        Ok(Outcome::Compute(variant)) => {
                            emitted += 1;
                            consume(Event::Variant(variant))
                        }
                        Ok(Outcome::Typed) => { sources.typed += 1; Ok(()) }
                        Ok(Outcome::Unavailable(error)) => {
                            sources.unavailable += 1;
                            if sources.unavailable <= 8 {
                                eprintln!("nvn: native archive compiler coverage missing digest={digest:02x?}: {error}; live use remains an explicit error");
                            }
                            Ok(())
                        }
                        Err(error) => Err(Error::Unsupported(error)),
                    }.and_then(|()| {
                        if known || ready % 128 == 0 || ready == digests.len() {
                            consume(Event::Progress(super::super::preparation::SourceProgress {
                                examined: ready, total: digests.len(), typed_done: known_ready,
                                typed_total: recipes.len(), active: active.load(Ordering::Acquire),
                            }))
                        } else { Ok(()) }
                    })
                }
                Err(mpsc::RecvTimeoutError::Timeout) if failure.is_none() => {
                    consume(Event::Progress(super::super::preparation::SourceProgress {
                        examined: ready,
                        total: digests.len(),
                        typed_done: known_ready,
                        typed_total: recipes.len(),
                        active: active.load(Ordering::Acquire),
                    }))
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            if let Err(error) = event {
                failure = Some(error);
                cancel.store(true, Ordering::Release);
            }
            if heartbeat.elapsed() >= Duration::from_secs(5) {
                eprintln!(
                    "nvn: native preparation CPU heartbeat sources={ready}/{} typed_recipes={known_ready}/{} compute_artifacts={emitted} elapsed_ms={}",
                    digests.len(),
                    recipes.len(),
                    started.elapsed().as_millis()
                );
                heartbeat = Instant::now();
            }
        }
        for handle in handles {
            match handle.join() {
                Ok(compiler) => sources.compilers.push(compiler),
                Err(_) if failure.is_none() => {
                    failure = Some(Error::Unsupported(
                        "native source compiler worker panicked".into(),
                    ))
                }
                Err(_) => (),
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        if ready + known_ready != total {
            return Err(Error::Argument.context("native source workers joined before completion"));
        }
        eprintln!(
            "nvn: known native compute requests rebuilt={known_ready}; current compiler and device ABI, same live artifact/declaration keys; no roots or guest bindings restored"
        );
        eprintln!(
            "nvn: original Ampere source compilation joined workers={workers} sources={ready} compute_artifacts={emitted} elapsed_ms={}",
            started.elapsed().as_millis()
        );
        Ok(sources)
    })
}

fn compile_one(
    root: &Path,
    digest: &[u8; 32],
    caps: vk::NativeCapabilities,
    compiler: &mut n::Compiler,
) -> Result<Outcome, String> {
    let source = n::Source::load_original(root, digest)
        .map_err(|error| format!("native original source: {error}"))?;
    match compiler.archive_eligibility(&source) {
        Ok(n::ArchiveEligibility::Typed) => return Ok(Outcome::Typed),
        Ok(n::ArchiveEligibility::Compute) => (),
        Err(n::CompileFailure::Shader(error)) => {
            return Ok(Outcome::Unavailable(format!("{error:?}")));
        }
        Err(error) => return Err(format!("native original eligibility: {error}")),
    }
    let subgroup32 = caps
        .subgroup32_stages
        .contains(vk::graphics::api::ShaderStageFlags::COMPUTE);
    let spec = n::Specialization {
        dynamic_texture_offsets: caps.dynamic_texture_offsets,
        cooperative_matrix: caps.cooperative_matrix,
        subgroup_size: if subgroup32 { 32 } else { caps.subgroup_size },
        ..Default::default()
    };
    match compiler.compile(&source, &spec) {
        Ok(artifact) => Ok(Outcome::Compute(ComputeVariant {
            source: source.identity(),
            artifact,
            declarations: Vec::new(),
        })),
        Err(n::CompileFailure::SourcePersistence(error)) => {
            Err(format!("native original source persistence: {error}"))
        }
        Err(n::CompileFailure::Optimizer(error)) => {
            Err(format!("native original source optimizer: {error}"))
        }
        Err(n::CompileFailure::Shader(error)) => Ok(Outcome::Unavailable(format!("{error:?}"))),
    }
}
