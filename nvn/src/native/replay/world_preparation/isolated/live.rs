//! Cold supervisors own only persisted CPU inputs. The renderer returns to
//! visibility consumers while a command waits for its exact compiled product.
use super::*;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    thread::JoinHandle,
};

pub(in crate::native::replay) enum LiveProduct {
    Ready(Arc<n::Artifact>),
    Pending(Arc<AtomicBool>),
}

struct Job {
    root: PathBuf,
    request: [u8; 32],
    ready: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    pressure: Arc<AtomicU64>,
    required: bool,
    serviced: Option<(u64, u64)>,
    thread: JoinHandle<Result<String, String>>,
}

#[derive(Default)]
pub(in crate::native::replay) struct LiveCompiler {
    jobs: HashMap<[u8; 32], Job>,
    failed: HashMap<[u8; 32], String>,
    predictions: Option<super::super::programs::PredictionHandle>,
}

// Publish on every exit, including panic. The consumer joins the completed
// supervisor to retain its real failure instead of retrying compilation.
struct Finished(Arc<AtomicBool>);
impl Drop for Finished {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

impl LiveCompiler {
    pub(in crate::native::replay) fn attach_predictions(
        &mut self,
        predictions: super::super::programs::PredictionHandle,
    ) {
        self.predictions = Some(predictions);
    }

    pub(in crate::native::replay) fn required_memory_pressure(&self, generation: u64) -> bool {
        self.jobs.values().any(|job| {
            let required = job.pressure.load(Ordering::Acquire);
            job.required
                && !job.ready.load(Ordering::Acquire)
                && required != 0
                && job.serviced != Some((generation, required))
        })
    }

    pub(in crate::native::replay) fn take_required_memory_pressure(
        &mut self,
        generation: u64,
    ) -> Option<u64> {
        self.jobs
            .values_mut()
            .filter_map(|job| {
                let required = job.pressure.load(Ordering::Acquire);
                if !job.required
                    || job.ready.load(Ordering::Acquire)
                    || required == 0
                    || job.serviced == Some((generation, required))
                {
                    return None;
                }
                job.serviced = Some((generation, required));
                Some(required)
            })
            .max()
    }

    pub(super) fn compile(
        &mut self,
        compiler: &mut n::Compiler,
        source: &n::Source,
        spec: &n::Specialization,
        cancel: Arc<AtomicBool>,
        anticipated: bool,
    ) -> Result<LiveProduct, String> {
        if cancel.load(Ordering::Acquire) {
            return Err("native CPU preparation cancelled".into());
        }
        if !anticipated {
            compiler
                .remember_live_request(source, spec)
                .map_err(|e| e.to_string())?;
        }
        let identity = n::compilation_identity(source, spec).map_err(|e| e.to_string())?;
        if !anticipated {
            if let Some(predictions) = &mut self.predictions {
                predictions.observe(identity, source, spec);
            }
        }
        if let Some(error) = self.failed.get(&identity) {
            return Err(error.clone());
        }
        if let Some(ready) = self
            .predictions
            .as_ref()
            .and_then(|owner| owner.claim(&identity))
        {
            return Ok(LiveProduct::Pending(ready));
        }
        if !self.jobs.contains_key(&identity)
            && let Some(artifact) = compiler
                .load_prepared(source, spec)
                .map_err(|e| e.to_string())?
        {
            return Ok(LiveProduct::Ready(artifact));
        }
        let workers = crate::native::replay::live_compilation::workers()?;
        let active = self
            .jobs
            .values()
            .filter(|job| !job.ready.load(Ordering::Acquire))
            .count();
        let limit = workers - usize::from(anticipated);
        if !self.jobs.contains_key(&identity) && active >= limit {
            if let Some(job) = self
                .jobs
                .values()
                .find(|job| !job.ready.load(Ordering::Acquire))
            {
                // A slot release retries this exact future request; it is not
                // the request's product or permission to execute its consumer.
                return Ok(LiveProduct::Pending(job.ready.clone()));
            }
            return Err("live CPU prediction allocation disabled".into());
        }
        let (root, request) = compiler
            .persist_cold_request(source, spec)
            .map_err(|e| e.to_string())?;
        if let Some(job) = self.jobs.get_mut(&identity) {
            job.required |= !anticipated;
            if job.root != root {
                return Err("native cold compiler source directory changed during a job".into());
            }
            if !job.ready.load(Ordering::Acquire) {
                return Ok(LiveProduct::Pending(job.ready.clone()));
            }
            let job = self
                .jobs
                .remove(&identity)
                .ok_or("native cold compiler job vanished")?;
            let reply = job
                .thread
                .join()
                .map_err(|_| "native cold supervisor panicked".to_string())
                .and_then(|reply| reply);
            let artifact = reply
                .and_then(|reply| checked_artifact(compiler, source, spec, &reply, "artifact\t"))
                .map_err(|error| {
                    // An unused prediction cannot fail replay. Its real consumer
                    // must still observe the original exact compilation failure.
                    self.failed.insert(identity, error.clone());
                    error
                })?;
            eprintln!(
                "nvn: native CPU cold resumed token={}; exact artifact checked before command retry",
                hex(&job.request)
            );
            return Ok(LiveProduct::Ready(artifact));
        }
        let target = CpuPreparationTarget {
            compute_subgroup_size: spec.subgroup_size,
            dynamic_texture_offsets: spec.dynamic_texture_offsets,
            cooperative_matrix: spec.cooperative_matrix,
            preserved_float16: spec.preserved_float16,
            denorm_flush_32: spec.denorm_flush_32,
        };
        let code_bytes = n::cold_source_bytes(source);
        let ready = Arc::new(AtomicBool::new(false));
        let finished = ready.clone();
        let directory = remote_directory();
        let worker_root = root.clone();
        let worker_cancel = cancel.clone();
        let pressure = Arc::new(AtomicU64::new(0));
        let worker_pressure = pressure.clone();
        let demand = self.predictions.as_ref().map(|owner| owner.demand());
        let thread = std::thread::Builder::new().name("native-cold-supervisor".into()).spawn(move || {
            let _demand = demand;
            let _finished = Finished(finished);
            if let Some(directory) = directory {
                remote::run(&directory, &worker_root, &request, target, code_bytes, &worker_cancel)
            } else {
                eprintln!("nvn: native cold CPU locality=desktop reason=no-server-session; retained bounded admission, renderer remains loanable");
                process::run_live(&worker_root, &hex(&request), target, code_bytes, &worker_cancel, &worker_pressure)
            }
        }).map_err(|e| format!("spawn native cold supervisor: {e}"))?;
        self.jobs.insert(
            identity,
            Job {
                root,
                request,
                ready: ready.clone(),
                cancel,
                pressure,
                required: !anticipated,
                serviced: None,
                thread,
            },
        );
        eprintln!(
            "nvn: native CPU cold pending token={} code_bytes={code_bytes} anticipated={anticipated} active_supervisors={} configured_workers={workers}; compiler owns no renderer or guest bytes, consuming command not issued",
            hex(&request),
            active + 1
        );
        Ok(LiveProduct::Pending(ready))
    }
}

impl Drop for LiveCompiler {
    fn drop(&mut self) {
        // Shared replay cancellation reaches every worker and its optimizer.
        // Never detach a supervisor that may still own an admitted child.
        for job in self.jobs.values() {
            job.cancel.store(true, Ordering::Release);
        }
        for (_, job) in self.jobs.drain() {
            if job.thread.join().is_err() {
                eprintln!("nvn: native cold supervisor panicked during shutdown");
            }
        }
    }
}
