//! Independent source and typed-recipe workers stream products to the owner.
use super::*;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

pub(super) const CHUNK_SIZE: usize = 5000;

pub(super) struct Sources {
    pub compilers: Vec<n::Compiler>,
    pub typed: usize,
    pub unavailable: usize,
}

pub(super) enum Event {
    Variant {
        index: usize,
        artifact: Arc<n::Artifact>,
    },
    Typed {
        index: usize,
        source: [u8; 32],
    },
    Unavailable {
        index: usize,
        source: [u8; 32],
        detail: String,
    },
}

pub(super) enum Outcome {
    Compute(Arc<n::Artifact>),
    Graphics(Arc<n::Artifact>),
    Typed,
    Unavailable(String),
}

pub(super) fn compile_filtered(
    root: &Path,
    digests: &[[u8; 32]],
    recipes: &[Recipe],
    target: CpuPreparationTarget,
    template: n::Compiler,
    assigned: &[usize],
    mut consume: impl FnMut(Option<Event>) -> Result<(), Error>,
) -> Result<Sources, Error> {
    let mut sources = Sources {
        compilers: Vec::new(),
        typed: 0,
        unavailable: 0,
    };
    let total = digests.len() + recipes.len();
    if assigned.iter().any(|&index| index >= total)
        || assigned.windows(2).any(|pair| pair[0] >= pair[1])
    {
        return Err("native preparation assignment is not unique ordered global indices".into());
    }
    let typed_total = assigned.partition_point(|&index| index < recipes.len());
    let source_total = assigned.len() - typed_total;
    let cpus = std::thread::available_parallelism().map_or(1, usize::from);
    let workers = cpus.clamp(1, 32).min(assigned.len());
    if workers == 0 {
        return Ok(sources);
    }
    let next = AtomicUsize::new(0);
    let cancel = AtomicBool::new(false);
    let recipe_claims = isolated::RecipeClaims::default();
    let (tx, rx) = mpsc::sync_channel(workers * 2);
    let started = Instant::now();
    eprintln!(
        "nvn: original Ampere source compilation workers={workers} sources={source_total} typed_recipes={typed_total} global_jobs={total} assigned={} compiler=independent driver=streamed",
        assigned.len()
    );
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for worker in 0..workers {
            let tx = tx.clone();
            let next = &next;
            let cancel = &cancel;
            let recipe_claims = &recipe_claims;
            let mut compiler = template.fork_worker();
            handles.push(scope.spawn(move || {
                let mut jobs = 0;
                let mut emitted = 0;
                while !cancel.load(Ordering::Acquire) {
                    let slot = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&index) = assigned.get(slot) else { break; };
                    // Actual typed requests enter first, not after every archive source joins.
                    let (digest, result) = if let Some(recipe) = recipes.get(index) {
                        let begin = Instant::now();
                        eprintln!("nvn: known native compute begin worker={worker} recipe={index} source={:02x?}", recipe.identity);
                        let result = isolate_worker(cancel, || isolated::recipe(root, recipe, target, &mut compiler, cancel, recipe_claims)).map(Outcome::Compute);
                        eprintln!("nvn: known native compute end worker={worker} recipe={index} source={:02x?} success={} elapsed_ms={}", recipe.identity, result.is_ok(), begin.elapsed().as_millis());
                        (recipe.identity, result)
                    } else {
                        let digest = digests[index - recipes.len()];
                        (digest, isolate_worker(cancel, || isolated::original(root, &digest, target, &mut compiler, cancel)))
                    };
                    jobs += 1;
                    emitted += usize::from(matches!(
                        &result,
                        Ok(Outcome::Compute(_) | Outcome::Graphics(_))
                    ));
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
                        Ok(Outcome::Compute(artifact) | Outcome::Graphics(artifact)) => {
                            emitted += 1;
                            consume(Some(Event::Variant { index, artifact }))
                        }
                        Ok(Outcome::Typed) => {
                            sources.typed += 1;
                            consume(Some(Event::Typed {
                                index,
                                source: digest,
                            }))
                        }
                        Ok(Outcome::Unavailable(error)) => {
                            sources.unavailable += 1;
                            if sources.unavailable <= 8 {
                                eprintln!(
                                    "nvn: native archive compiler coverage missing digest={digest:02x?}: {error}; live use remains an explicit error"
                                );
                            }
                            consume(Some(Event::Unavailable {
                                index,
                                source: digest,
                                detail: error,
                            }))
                        }
                        Err(error) => Err(error),
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) if failure.is_none() => consume(None),
                Err(mpsc::RecvTimeoutError::Timeout) => Ok(()),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            if let Err(error) = event {
                failure = Some(error);
                cancel.store(true, Ordering::Release);
            }
            if heartbeat.elapsed() >= Duration::from_secs(5) {
                eprintln!(
                    "nvn: native preparation CPU heartbeat sources={ready}/{} typed_recipes={known_ready}/{} compute_artifacts={emitted} elapsed_ms={}",
                    source_total,
                    typed_total,
                    started.elapsed().as_millis()
                );
                heartbeat = Instant::now();
            }
        }
        for handle in handles {
            match handle.join() {
                Ok(compiler) => sources.compilers.push(compiler),
                Err(_) if failure.is_none() => {
                    failure = Some("native source compiler worker panicked".into())
                }
                Err(_) => (),
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        if ready + known_ready != assigned.len() {
            return Err("native source workers joined before completion".into());
        }
        eprintln!(
            "nvn: known native compute requests checked={known_ready}; current compiler and device ABI, same live artifact/declaration keys; no roots or guest bindings restored"
        );
        eprintln!(
            "nvn: original Ampere source compilation joined workers={workers} sources={ready} compute_artifacts={emitted} elapsed_ms={}",
            started.elapsed().as_millis()
        );
        Ok(sources)
    })
}

pub(super) fn compile_one_direct(
    root: &Path,
    digest: &[u8; 32],
    target: CpuPreparationTarget,
    compiler: &mut n::Compiler,
) -> Result<Outcome, String> {
    let source = n::Source::load_original(root, digest)
        .map_err(|error| format!("native original source: {error}"))?;
    let eligibility = match compiler.archive_eligibility(&source) {
        Ok(n::ArchiveEligibility::Typed) => return Ok(Outcome::Typed),
        Ok(eligibility) => eligibility,
        Err(n::CompileFailure::Shader(error)) => {
            return Ok(Outcome::Unavailable(format!("{error:?}")));
        }
        Err(error) => return Err(format!("native original eligibility: {error}")),
    };
    if target.sampled_limit == 0
        && source
            .analysis()
            .is_ok_and(|analysis| !analysis.images.is_empty())
    {
        return Ok(Outcome::Typed);
    }
    let spec = target.original_specialization(&source)?;
    let result = match eligibility {
        n::ArchiveEligibility::Compute | n::ArchiveEligibility::Graphics => {
            compiler.compile(&source, &spec)
        }
        n::ArchiveEligibility::Typed => unreachable!(),
    };
    match result {
        Ok(artifact) => Ok(match eligibility {
            n::ArchiveEligibility::Compute => Outcome::Compute(artifact),
            n::ArchiveEligibility::Graphics => Outcome::Graphics(artifact),
            n::ArchiveEligibility::Typed => unreachable!(),
        }),
        Err(n::CompileFailure::SourcePersistence(error)) => {
            Err(format!("native original source persistence: {error}"))
        }
        Err(n::CompileFailure::Optimizer(error)) => {
            Err(format!("native original source optimizer: {error}"))
        }
        Err(n::CompileFailure::Shader(error)) => Ok(Outcome::Unavailable(format!("{error:?}"))),
    }
}

fn isolate_worker<T>(
    cancel: &AtomicBool,
    work: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_else(|_| {
        cancel.store(true, Ordering::Release);
        Err("native source compiler worker panicked".into())
    })
}
