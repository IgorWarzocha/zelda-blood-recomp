//! Rebuild actual graphics artifacts concurrently with compute/driver preparation.
use super::*;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc,
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
mod image_candidates;
mod image_family;
mod image_projection;

pub(super) struct Session {
    cancel: Arc<AtomicBool>,
    ready: Arc<AtomicUsize>,
    total: usize,
    jobs: Arc<preparation::jobs::Jobs>,
    candidates: Arc<image_candidates::Progress>,
    handle: Option<JoinHandle<Result<Vec<n::Compiler>, String>>>,
}

impl Session {
    pub(super) fn progress(&self) -> Arc<preparation::jobs::Jobs> {
        self.jobs.clone()
    }
    pub(super) fn begin(owner: &mut Executor, root: &Path) -> Result<Self, Error> {
        owner
            .programs
            .compiler
            .recover_graphics_requests()
            .map_err(|error| Error::Unsupported(error.to_string()))?;
        let requests = n::GraphicsRequest::inventory(root).map_err(Error::Unsupported)?;
        let total = requests.len();
        let jobs = preparation::jobs::Jobs::new(total);
        if let Some(screen) = owner.preparation.as_mut() {
            screen.set_graphics_jobs(jobs.clone());
        }
        let worker_jobs = jobs.clone();
        let caps = owner.gpu.native_capabilities();
        let target = CpuPreparationTarget::from(caps);
        let sampled_capacity = owner.gpu.native_sampled_capacity_limit(true);
        let compiler = owner.programs.compiler.fork_worker();
        let root = root.to_path_buf();
        let cancel = Arc::new(AtomicBool::new(false));
        let ready = Arc::new(AtomicUsize::new(0));
        let worker_cancel = cancel.clone();
        let worker_ready = ready.clone();
        let candidates = Arc::new(image_candidates::Progress::default());
        let worker_candidates = candidates.clone();
        let handle = std::thread::spawn(move || {
            let workers = std::thread::available_parallelism()
                .map_or(1, usize::from)
                .min(12)
                .min(total);
            let next = AtomicUsize::new(0);
            let claimed = Mutex::new(HashSet::new());
            let families = image_family::Catalog::default();
            let projections = image_projection::Catalog::default();
            let (tx, rx) = mpsc::sync_channel(workers.max(1) * 2);
            let started = Instant::now();
            let cancel = worker_cancel.as_ref();
            let locality = if isolated::live_compilation_is_local() {
                "local-bounded"
            } else {
                "existing-server-session"
            };
            eprintln!(
                "nvn: graphics artifact preparation start known_requests={total} workers={workers} CPU={locality} sampled_capacity_limit={sampled_capacity} concurrent_compute=true driver_jobs=0 current_device_facts=true"
            );
            let mut compilers = std::thread::scope(|scope| {
                let mut handles = Vec::new();
                for _ in 0..workers {
                    let next = &next;
                    let requests = &requests;
                    let claimed = &claimed;
                    let families = &families;
                    let projections = &projections;
                    let root = &root;
                    let tx = tx.clone();
                    let mut compiler = compiler.fork_worker();
                    let jobs = worker_jobs.clone();
                    handles.push(scope.spawn(move || {
                        while !cancel.load(Ordering::Acquire) {
                            let index = next.fetch_add(1, Ordering::Relaxed);
                            let Some(&key) = requests.get(index) else {
                                break;
                            };
                            let result = preparation::jobs::supervise(&jobs, cancel, || {
                                let request = n::GraphicsRequest::load(root, key)?;
                                let source = request.load_source(root)?;
                                let stage = source.info().map_err(|e| e.to_string())?.stage;
                                let flags = native_shader::flags(stage);
                                if stage == n::Stage::Compute || !caps.shader_stages.contains(flags)
                                {
                                    return Err(format!(
                                        "graphics request stage unavailable: {stage:?}"
                                    ));
                                }
                                let subgroup = if caps.subgroup32_stages.contains(flags) {
                                    32
                                } else {
                                    caps.subgroup_size
                                };
                                let mut spec = request.for_device(
                                    subgroup,
                                    target.dynamic_texture_offsets,
                                    target.cooperative_matrix,
                                    target.preserved_float16,
                                    target.denorm_flush_32,
                                );
                                native_shader::images::graphics_image_counts(
                                    stage,
                                    &mut spec,
                                    sampled_capacity,
                                );
                                families.consider(key, &source, &spec);
                                projections.consider(key, &source, &spec, sampled_capacity);
                                let generic = if sampled_capacity >= 4 {
                                    let analysis = source.analysis().map_err(|e| e.to_string())?;
                                    let mut generic = spec.clone();
                                    n::SingleSampledImage::specialize(
                                        analysis.as_ref(),
                                        &mut generic,
                                    )
                                    .then_some(generic)
                                } else {
                                    None
                                };
                                let outcome = isolated::graphics(
                                    root,
                                    &request,
                                    source,
                                    spec,
                                    target,
                                    &mut compiler,
                                    cancel,
                                    claimed,
                                )?;
                                if let Some(generic) = generic {
                                    isolated::graphics(
                                        root,
                                        &request,
                                        request.load_source(root)?,
                                        generic,
                                        target,
                                        &mut compiler,
                                        cancel,
                                        claimed,
                                    )?;
                                }
                                Ok(outcome)
                            });
                            if tx.send(result).is_err() {
                                break;
                            }
                        }
                        compiler
                    }));
                }
                drop(tx);
                let mut rebuilt = 0;
                let mut shared = 0;
                let mut failure = None;
                // Drain independently of the owner consuming remote compute products.
                // Otherwise graphics results could fill a window and block both paths.
                for result in rx {
                    match result {
                        Ok(outcome) => {
                            worker_ready.fetch_add(1, Ordering::Release);
                            match outcome {
                                isolated::GraphicsOutcome::Warm => (),
                                isolated::GraphicsOutcome::Rebuilt => rebuilt += 1,
                                isolated::GraphicsOutcome::Shared => shared += 1,
                            }
                        }
                        Err(error) => {
                            if failure.is_none() {
                                failure = Some(worker_jobs.failure().unwrap_or(error));
                            }
                            cancel.store(true, Ordering::Release);
                        }
                    }
                }
                let mut compilers = Vec::new();
                for handle in handles {
                    match handle.join() {
                        Ok(compiler) => compilers.push(compiler),
                        Err(_) if failure.is_none() => {
                            failure = Some("graphics artifact worker panicked".into());
                        }
                        Err(_) => (),
                    }
                }
                worker_jobs.cancel_queued();
                if let Some(error) = failure {
                    return Err(error);
                }
                let ready = worker_ready.load(Ordering::Acquire);
                if ready != total {
                    return Err("graphics artifact preparation incomplete or cancelled".into());
                }
                eprintln!(
                    "nvn: graphics artifact preparation complete ready={ready} rebuilt={rebuilt} coalesced={shared} warm={} elapsed_ms={} driver_jobs=0; exact compiler store products only, live resources and unforeseen variants remain live",
                    ready - rebuilt - shared,
                    started.elapsed().as_millis()
                );
                Ok(compilers)
            })?;
            // Required requests have all joined. Optional hypotheses cannot
            // take a graphics worker ahead of an observed graphics CPU product.
            compilers.extend(projections.prepare(
                &root,
                target,
                &compiler,
                cancel,
                &worker_candidates,
                workers,
            ));
            compilers.extend(families.prepare(
                &root,
                target,
                &compiler,
                cancel,
                &worker_candidates,
                workers,
            ));
            Ok(compilers)
        });
        Ok(Self {
            cancel,
            ready,
            total,
            jobs,
            candidates,
            handle: Some(handle),
        })
    }

    pub(super) fn finish(mut self, owner: &mut Executor) -> Result<(), Error> {
        while !self.handle.as_ref().unwrap().is_finished() {
            let candidates = self.candidates.total.load(Ordering::Acquire);
            if candidates == 0 {
                owner.preparation_progress(
                    "GRAPHICS ARTIFACTS",
                    self.ready.load(Ordering::Acquire),
                    self.total,
                )?;
            } else {
                owner.preparation_progress(
                    self.candidates.caption(),
                    self.candidates.completed.load(Ordering::Acquire),
                    candidates,
                )?;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let compilers = self
            .handle
            .take()
            .unwrap()
            .join()
            .map_err(|_| Error::Unsupported("graphics artifact preparation panicked".into()))?
            .map_err(Error::Unsupported)?;
        for compiler in compilers {
            owner
                .programs
                .compiler
                .merge_prepared(compiler)
                .map_err(|e| Error::Unsupported(e.to_string()))?;
        }
        owner.preparation_progress("GRAPHICS ARTIFACTS", self.total, self.total)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
            self.jobs.cancel_queued();
        }
    }
}
