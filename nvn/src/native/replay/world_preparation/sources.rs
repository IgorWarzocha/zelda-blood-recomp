//! Independent native source compilation. Only the owner updates progress.
use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc,
};

pub(super) struct Sources {
    pub artifacts: Vec<Arc<n::Artifact>>,
    pub compilers: Vec<n::Compiler>,
    pub typed: usize,
    pub unavailable: usize,
}

enum Outcome {
    Compute(Arc<n::Artifact>),
    Typed,
    Unavailable(String),
}

pub(super) fn compile(
    root: &Path,
    digests: &[[u8; 32]],
    caps: vk::NativeCapabilities,
    template: n::Compiler,
    mut progress: impl FnMut(usize, usize) -> Result<(), Error>,
) -> Result<Sources, Error> {
    let mut sources = Sources {
        artifacts: Vec::new(),
        compilers: Vec::new(),
        typed: 0,
        unavailable: 0,
    };
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(12)
        .min(digests.len());
    if workers == 0 {
        return Ok(sources);
    }
    let next = AtomicUsize::new(0);
    let cancel = AtomicBool::new(false);
    let (tx, rx) = mpsc::sync_channel(workers * 2);
    let started = std::time::Instant::now();
    eprintln!(
        "nvn: original Ampere source compilation workers={workers} sources={} compiler=independent; actual native emission, not discovery-only parallelism",
        digests.len()
    );
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for worker in 0..workers {
            let tx = tx.clone();
            let next = &next;
            let cancel = &cancel;
            let mut compiler = template.fork_worker();
            handles.push(scope.spawn(move || {
                let mut jobs = 0;
                let mut emitted = 0;
                while !cancel.load(Ordering::Acquire) {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(digest) = digests.get(index) else {
                        break;
                    };
                    let result = compile_one(root, digest, caps, &mut compiler);
                    jobs += 1;
                    emitted += usize::from(matches!(&result, Ok(Outcome::Compute(_))));
                    if tx.send((*digest, result)).is_err() {
                        break;
                    }
                }
                eprintln!(
                    "nvn: original Ampere source compiler worker={worker} sources={jobs} compute_artifacts={emitted} elapsed_ms={}",
                    started.elapsed().as_millis()
                );
                compiler
            }));
        }
        drop(tx);
        let mut failure = None;
        let mut ready = 0;
        // Drain even after cancellation: workers can be blocked on the bounded
        // result queue and must join before returning the first real failure.
        for (digest, result) in rx {
            if failure.is_some() {
                continue;
            }
            ready += 1;
            match result {
                Ok(Outcome::Compute(artifact)) => sources.artifacts.push(artifact),
                Ok(Outcome::Typed) => sources.typed += 1,
                Ok(Outcome::Unavailable(error)) => {
                    sources.unavailable += 1;
                    if sources.unavailable <= 8 {
                        eprintln!(
                            "nvn: native archive compiler coverage missing digest={digest:02x?}: {error}; live use remains an explicit error"
                        );
                    }
                }
                Err(error) => {
                    failure = Some(Error::Unsupported(error));
                    cancel.store(true, Ordering::Release);
                    continue;
                }
            }
            if ready % 128 == 0 || ready == digests.len() {
                if let Err(error) = progress(ready, digests.len()) {
                    failure = Some(error);
                    cancel.store(true, Ordering::Release);
                }
            }
        }
        for handle in handles {
            match handle.join() {
                Ok(compiler) => sources.compilers.push(compiler),
                Err(_) if failure.is_none() => {
                    failure = Some(Error::Unsupported(
                        "native source compiler worker panicked".into(),
                    ));
                }
                Err(_) => (),
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        if ready != digests.len() {
            return Err(Error::Argument.context("native source workers joined before completion"));
        }
        eprintln!(
            "nvn: original Ampere source compilation joined workers={workers} sources={ready} compute_artifacts={} elapsed_ms={}",
            sources.artifacts.len(),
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
    let analysis = match source.analysis() {
        Ok(analysis) => analysis,
        Err(error) => return Ok(Outcome::Unavailable(format!("{error:?}"))),
    };
    if analysis.program.stage != n::Stage::Compute || !analysis.images.is_empty() {
        return Ok(Outcome::Typed);
    }
    let subgroup32 = caps
        .subgroup32_stages
        .contains(vk::graphics::api::ShaderStageFlags::COMPUTE);
    let spec = n::Specialization {
        cooperative_matrix: caps.cooperative_matrix,
        subgroup_size: if subgroup32 { 32 } else { caps.subgroup_size },
        ..Default::default()
    };
    match compiler.compile(&source, &spec) {
        Ok(artifact) => Ok(Outcome::Compute(artifact)),
        Err(n::CompileFailure::SourcePersistence(error)) => {
            Err(format!("native original source persistence: {error}"))
        }
        Err(n::CompileFailure::Optimizer(error)) => {
            Err(format!("native original source optimizer: {error}"))
        }
        Err(n::CompileFailure::Shader(error)) => Ok(Outcome::Unavailable(format!("{error:?}"))),
    }
}
