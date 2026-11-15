//! Bounded immutable predictions, installed only by the renderer owner.
//! Each cold job owns a session so an unused prediction cannot poison another.
use super::required::{Job, Program};
use super::*;
use crate::native::{Error, fast_map::FastMap, replay::native_shader::metadata};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

struct Pending {
    compiler: vk::NativeComputePreparationSession<Job>,
    key: Key,
    id: u64,
    signal: Arc<AtomicBool>,
    pressure: Arc<AtomicU64>,
    claimed: bool,
    priority: Arc<AtomicBool>,
    serviced: Option<(u64, u64)>,
}

#[derive(Default)]
pub(super) struct Anticipated {
    pending: Vec<Pending>,
    failed: FastMap<Key, vk::Error>,
}

pub(in crate::native::replay) struct Permit {
    compiler: vk::NativeComputePreparationSession<Job>,
    reservation: vk::NativePreparationPermit<Job>,
}

impl Pipelines {
    pub(in crate::native::replay) fn reserve_anticipated(
        &mut self,
        gpu: &mut vk::GameRenderer,
        key: &Key,
    ) -> Result<Option<Permit>, Error> {
        if self.entries.contains_key(key)
            || self.required_contains(key)
            || self.anticipated.failed.contains_key(key)
            || self.anticipated.pending.iter().any(|job| &job.key == key)
        {
            return Ok(None);
        }
        let workers =
            crate::native::replay::live_compilation::workers().map_err(Error::Unsupported)?;
        if workers == 1 {
            return Ok(None);
        }
        // Keep new predictions from taking released credits while the required
        // lane is waiting. Already admitted calls retain their real ownership.
        if let Some(signal) = self.required_credit_wait_signal() {
            return Err(Error::NativeCompilationPending(signal));
        }
        if self.anticipated.pending.len() >= workers - 1 {
            // Retain this future command for a real slot release instead of
            // dropping a known recipe. Any returned prediction can free a slot;
            // lookahead also observes the other completion signals below.
            return Err(Error::NativeCompilationPending(
                self.anticipated.pending[0].signal.clone(),
            ));
        }
        let mut compiler = gpu
            .begin_live_native_preparation()
            .map_err(Error::Renderer)?;
        let Some(reservation) = compiler.try_reserve().map_err(Error::Renderer)? else {
            return Ok(None);
        };
        Ok(Some(Permit {
            compiler,
            reservation,
        }))
    }

    pub(in crate::native::replay) fn anticipate_graphics(
        &mut self,
        permit: Permit,
        key: Key,
        recipe: g::GraphicsPipelinePreparation,
        options: vk::NativePipelineOptions,
    ) -> Result<(), Error> {
        self.anticipate(permit, key, Program::Graphics { recipe }, options)
    }

    pub(in crate::native::replay) fn anticipate_compute(
        &mut self,
        permit: Permit,
        key: Key,
        id: u64,
        product: Arc<metadata::Product>,
        options: vk::NativePipelineOptions,
    ) -> Result<(), Error> {
        self.anticipate(permit, key, Program::Compute { id, product }, options)
    }

    fn anticipate(
        &mut self,
        mut permit: Permit,
        key: Key,
        program: Program,
        mut options: vk::NativePipelineOptions,
    ) -> Result<(), Error> {
        use vk::NativeComputeJob;
        options.specialization = Arc::from([]);
        options.cache_only = false;
        let signal = Arc::new(AtomicBool::new(false));
        let pressure = Arc::new(AtomicU64::new(0));
        let priority = Arc::new(AtomicBool::new(false));
        let job = Job {
            program,
            options,
            signal: signal.clone(),
            pressure: pressure.clone(),
            required: priority.clone(),
            ceiling: crate::native::replay::live_compilation::workers()
                .map_err(Error::Unsupported)?,
        };
        let id = job.id();
        permit
            .compiler
            .submit_reserved(permit.reservation, job)
            .map_err(Error::Renderer)?;
        self.anticipated.pending.push(Pending {
            compiler: permit.compiler,
            key,
            id,
            signal,
            pressure,
            claimed: false,
            priority,
            serviced: None,
        });
        eprintln!(
            "nvn: native lookahead driver QUEUED id={id} pending={} configured_workers={}; one required lane reserved, immutable recipe only, future command not issued",
            self.anticipated.pending.len(),
            crate::native::replay::live_compilation::workers().map_err(Error::Unsupported)?
        );
        Ok(())
    }

    pub(in crate::native::replay) fn poll_anticipated(
        &mut self,
        gpu: &mut vk::GameRenderer,
        counts: &mut [u64; 2],
    ) {
        let mut at = 0;
        while at < self.anticipated.pending.len() {
            let pending = &mut self.anticipated.pending[at];
            let mut installed = false;
            let id = pending.id;
            let result = pending.compiler.poll(gpu, |_, ready, _, _| {
                installed = ready == id;
                installed
            });
            if !installed && result.is_ok() {
                at += 1;
                continue;
            }
            let pending = self.anticipated.pending.swap_remove(at);
            match result {
                Ok(_) if installed => {
                    let slot = usize::from(matches!(&pending.key, Key::Graphics(_)));
                    crate::native::lifecycle::event(|| {
                        format!("pso=owner_insert id={id} key={:?}", pending.key)
                    });
                    self.entries.insert(pending.key, id);
                    counts[slot] += 1;
                    eprintln!(
                        "nvn: native lookahead driver READY id={id} claimed={}; owner-installed exact executable, no command/resource readiness claimed",
                        pending.claimed
                    );
                }
                Err(error) => {
                    eprintln!(
                        "nvn: native lookahead driver FAILED id={id} claimed={} error={error:?}; retained for exact consumer",
                        pending.claimed
                    );
                    self.anticipated.failed.insert(pending.key, error);
                }
                _ => unreachable!(),
            }
        }
    }

    pub(in crate::native::replay) fn anticipated_progress_ready(&self) -> bool {
        self.anticipated
            .pending
            .iter()
            .any(|job| job.signal.load(Ordering::Acquire))
    }

    pub(super) fn require_anticipated(&mut self, key: &Key) -> Result<(), Error> {
        if let Some(error) = self.anticipated.failed.get(key) {
            return Err(Error::Renderer(*error));
        }
        if let Some(job) = self
            .anticipated
            .pending
            .iter_mut()
            .find(|job| &job.key == key)
        {
            job.claimed = true;
            job.priority.store(true, Ordering::Release);
            return Err(Error::NativeCompilationPending(job.signal.clone()));
        }
        Ok(())
    }

    pub(super) fn anticipated_memory_pressure(&self, generation: u64) -> bool {
        self.anticipated.pending.iter().any(|job| {
            let required = job.pressure.load(Ordering::Acquire);
            job.claimed && required != 0 && job.serviced != Some((generation, required))
        })
    }

    pub(super) fn take_anticipated_memory_pressure(&mut self, generation: u64) -> Option<u64> {
        self.anticipated
            .pending
            .iter_mut()
            .filter_map(|job| {
                let required = job.pressure.load(Ordering::Acquire);
                if !job.claimed || required == 0 || job.serviced == Some((generation, required)) {
                    return None;
                }
                job.serviced = Some((generation, required));
                Some(required)
            })
            .max()
    }
}
