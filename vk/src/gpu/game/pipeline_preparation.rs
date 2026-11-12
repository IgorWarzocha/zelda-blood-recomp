//! Shared parallel driver compilation, followed by owner-thread installation. No GPU
//! dispatch, guest resource binding or completion is fabricated by preparation.
use std::{
    collections::HashSet,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
};

use super::{GameRenderer, graphics::ComputePipelinePreparation, pipeline::Program};
use crate::Error;

impl GameRenderer {
    /// Select a bounded compiler count for captured-workload comparisons. The
    /// normal game defaults to twelve, bounded by available logical CPUs.
    pub fn set_preparation_workers(&mut self, workers: usize) -> Result<(), Error> {
        if !(1..=12).contains(&workers) {
            return Err(Error::Unsupported);
        }
        self.preparation_workers = workers;
        Ok(())
    }

    /// Workers share the driver's internally synchronized cache. Snapshot and
    /// teardown use exclusive host leases; creation holds concurrent leases.
    /// Progress runs on the owning thread, after the real object is installed.
    /// Returning false cancels new jobs, drains in-flight work and joins workers.
    pub fn install_compute_preparation(
        &mut self,
        jobs: &[ComputePipelinePreparation<'_>],
        mut progress: impl FnMut(&mut Self, u64, usize, usize) -> bool,
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let mut ids = HashSet::new();
        for job in jobs {
            if self.programs.contains_key(&job.id) || !ids.insert(job.id) {
                return Err(Error::Phase);
            }
            if job.cooperative_matrix {
                self.validate_cooperative_compute(job.local_size)?;
            }
        }
        let logical = self.logical.clone();
        run(
            self,
            "compute",
            jobs.len(),
            |index| (!jobs[index].bindings.is_empty(), jobs[index].spirv.len()),
            |index, cache| {
                let job = &jobs[index];
                Program::create(
                    &logical.device,
                    cache,
                    job.spirv,
                    &job.bindings,
                    logical.cooperative_matrix,
                    job.cooperative_matrix,
                )
            },
            |owner, index, program, ready, total| {
                let id = jobs[index].id;
                owner.programs.insert(id, program);
                progress(owner, id, ready, total)
            },
            |program, device| program.destroy(device),
        )
    }
}

/// One scheduling/cache/cancellation contract for compute and graphics jobs.
pub(super) fn run<T: Send>(
    owner: &mut GameRenderer,
    kind: &'static str,
    jobs: usize,
    priority: impl Fn(usize) -> (bool, usize),
    compile: impl Fn(usize, &crate::gpu::pipeline_cache::PipelineCache) -> Result<T, Error> + Sync,
    mut install: impl FnMut(&mut GameRenderer, usize, T, usize, usize) -> bool,
    release: impl Fn(T, &ash::Device) + Sync,
) -> Result<(), Error> {
    if jobs == 0 {
        return Ok(());
    }
    // Known typed jobs follow archive sources at the handoff; a cold typed
    // pipeline can otherwise monopolize the final worker. Start them first,
    // then use module size as a cost proxy, not a compilation-time guarantee.
    let mut order: Vec<_> = (0..jobs).map(|index| (index, priority(index))).collect();
    order.sort_by_key(|&(_, cost)| std::cmp::Reverse(cost));
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(owner.preparation_workers)
        .min(jobs);
    let logical = owner.logical.clone();
    if workers == 1 {
        let started = std::time::Instant::now();
        eprintln!(
            "vk: {kind} preparation workers=1 jobs={jobs} cache=shared-serial order=typed-largest-spirv-first"
        );
        for (ready, &(index, (typed, words))) in order.iter().enumerate() {
            let item = std::time::Instant::now();
            let object = compile(index, &logical.pipeline_cache)?;
            eprintln!(
                "vk: {kind} compiler worker=0 job={index} typed={typed} spirv_words={words} elapsed_ms={} success=true",
                item.elapsed().as_millis()
            );
            if !install(owner, index, object, ready + 1, jobs) {
                return Err(Error::ShutDown);
            }
        }
        eprintln!(
            "vk: {kind} preparation joined workers=1 ready={jobs} total={jobs} elapsed_ms={} success=true",
            started.elapsed().as_millis()
        );
        return Ok(());
    }
    let next = AtomicUsize::new(0);
    let cancel = AtomicBool::new(false);
    let (tx, rx) = mpsc::channel();
    let mut failure = None;
    let mut ready = 0;
    let started = std::time::Instant::now();
    eprintln!(
        "vk: {kind} preparation workers={workers} jobs={} cache=shared-internally-synchronized order=typed-largest-spirv-first",
        jobs
    );
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for worker in 0..workers {
            let tx = tx.clone();
            let logical = &logical;
            let next = &next;
            let order = &order;
            let cancel = &cancel;
            let compile = &compile;
            let release = &release;
            let handle = std::thread::Builder::new().name(format!("vk-compile-{worker}")).spawn_scoped(scope, move || {
                while !cancel.load(Ordering::Acquire) {
                    let ordinal = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&(index, (typed, words))) = order.get(ordinal) else { break; };
                    let start_ms = started.elapsed().as_millis();
                    let item = std::time::Instant::now();
                    let result = compile(index, &logical.pipeline_cache);
                    if result.is_err() { cancel.store(true, Ordering::Release); }
                    eprintln!("vk: {kind} compiler worker={worker} job={index} typed={typed} spirv_words={words} start_ms={start_ms} elapsed_ms={} success={}", item.elapsed().as_millis(), result.is_ok());
                    if let Err(unsent) = tx.send((index, result)) {
                        if let Ok(program) = unsent.0.1 { release(program, &logical.device); }
                        break;
                    }
                }
            });
            match handle {
                Ok(handle) => handles.push(handle),
                Err(error) => {
                    eprintln!("vk: {kind} compiler spawn failed={error}");
                    cancel.store(true, Ordering::Release);
                    failure.get_or_insert(Error::Pipeline);
                    break;
                }
            }
        }
        drop(tx);
        for (index, result) in rx {
            match result {
                Ok(program) => {
                    if failure.is_none() {
                        ready += 1;
                        if !install(owner, index, program, ready, jobs) {
                            failure = Some(Error::ShutDown);
                            cancel.store(true, Ordering::Release);
                        }
                    } else {
                        release(program, &logical.device);
                    }
                }
                Err(error) => {
                    failure.get_or_insert(error);
                    cancel.store(true, Ordering::Release);
                }
            }
        }
        for handle in handles {
            if handle.join().is_err() {
                eprintln!("vk: {kind} compiler worker panicked; preparation incomplete");
                failure.get_or_insert(Error::Pipeline);
            }
        }
    });
    if ready != jobs {
        failure.get_or_insert(Error::Pipeline);
    }
    eprintln!(
        "vk: {kind} preparation joined workers={workers} ready={ready} total={} elapsed_ms={} success={}",
        jobs,
        started.elapsed().as_millis(),
        failure.is_none()
    );
    failure.map_or(Ok(()), Err)
}
