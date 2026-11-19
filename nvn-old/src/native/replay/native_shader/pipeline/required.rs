//! Required executables park their consumer, never substitute an optional PSO.
use super::*;
use crate::native::{Error, replay::native_shader::metadata};
use std::{
    collections::VecDeque,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

pub(in crate::native::replay) struct Job {
    pub(super) program: Program,
    pub(super) options: vk::NativePipelineOptions,
    pub(super) signal: Arc<AtomicBool>,
    pub(super) pressure: Arc<AtomicU64>,
    pub(super) required: Arc<AtomicBool>,
    pub(super) ceiling: usize,
}

pub(super) enum Program {
    Compute {
        id: u64,
        product: Arc<metadata::Product>,
    },
    Graphics {
        recipe: g::GraphicsPipelinePreparation,
    },
}

impl vk::NativeComputeJob for Job {
    fn id(&self) -> u64 {
        match &self.program {
            Program::Compute { id, .. } => *id,
            Program::Graphics { recipe, .. } => recipe.id,
        }
    }
    fn spirv(&self) -> &[u32] {
        match &self.program {
            Program::Compute { product, .. } => &product.artifact.spirv,
            Program::Graphics { .. } => &[],
        }
    }
    fn bindings(&self) -> &[g::DescriptorBinding] {
        match &self.program {
            Program::Compute { product, .. } => &product.declarations,
            Program::Graphics { recipe, .. } => &recipe.bindings,
        }
    }
    fn options(&self) -> vk::NativePipelineOptions {
        self.options.clone()
    }
    fn graphics(&self) -> Option<&g::GraphicsPipelinePreparation> {
        match &self.program {
            Program::Graphics { recipe, .. } => Some(recipe),
            Program::Compute { .. } => None,
        }
    }
    fn spirv_words(&self) -> usize {
        self.graphics().map_or_else(
            || self.spirv().len(),
            |recipe| recipe.stages.iter().map(|stage| stage.spirv.len()).sum(),
        )
    }
    fn artifact_fingerprint(&self) -> Option<[u8; 32]> {
        match &self.program {
            Program::Compute { product, .. } => Some(product.artifact.fingerprint),
            Program::Graphics { .. } => None,
        }
    }
    fn completion_signal(&self) -> Option<Arc<AtomicBool>> {
        Some(self.signal.clone())
    }
    fn driver_memory_pressure(&self, required_bytes: u64) {
        if self.pressure.swap(required_bytes, Ordering::AcqRel) == 0 && required_bytes != 0 {
            crate::native::replay::live_compilation::driver_credit_wait();
        }
    }
    fn driver_started(&self) {
        self.pressure.store(0, Ordering::Release);
        crate::native::replay::live_compilation::driver_started();
    }
    fn driver_returned(&self, success: bool) {
        crate::native::replay::live_compilation::driver_returned(success);
    }
    fn live_admission(&self) -> Option<(usize, bool)> {
        Some((self.ceiling, self.required.load(Ordering::Acquire)))
    }
}

struct Pending {
    id: u64,
    key: Key,
    signal: Arc<AtomicBool>,
    pressure: Arc<AtomicU64>,
    serviced: Option<(u64, u64)>,
}

#[derive(Default)]
pub(super) struct Required {
    compiler: Option<vk::NativeComputePreparationSession<Job>>,
    pending: VecDeque<Pending>,
}

impl Pipelines {
    pub(super) fn required_credit_wait_signal(&self) -> Option<Arc<AtomicBool>> {
        self.required.pending.iter().find_map(|job| {
            (job.pressure.load(Ordering::Acquire) != 0 && !job.signal.load(Ordering::Acquire))
                .then(|| job.signal.clone())
        })
    }

    pub(in crate::native::replay) fn required_memory_pressure(&self, generation: u64) -> bool {
        self.anticipated_memory_pressure(generation)
            || self.required.pending.iter().any(|job| {
                let required = job.pressure.load(Ordering::Acquire);
                required != 0 && job.serviced != Some((generation, required))
            })
    }

    pub(in crate::native::replay) fn take_required_memory_pressure(
        &mut self,
        generation: u64,
    ) -> Option<u64> {
        let anticipated = self.take_anticipated_memory_pressure(generation);
        self.required
            .pending
            .iter_mut()
            .filter_map(|job| {
                let required = job.pressure.load(Ordering::Acquire);
                if required == 0 || job.serviced == Some((generation, required)) {
                    return None;
                }
                job.serviced = Some((generation, required));
                Some(required)
            })
            .max()
            .into_iter()
            .chain(anticipated)
            .max()
    }

    pub(in crate::native::replay) fn poll_required(
        &mut self,
        gpu: &mut vk::GameRenderer,
        counts: &mut [u64; 2],
    ) -> Result<(), Error> {
        self.poll_anticipated(gpu, counts);
        let required = &mut self.required;
        let Some(compiler) = &mut required.compiler else {
            return Ok(());
        };
        let pending = &mut required.pending;
        let entries = &mut self.entries;
        let mut invalid = false;
        compiler.poll(gpu, |_, id, _, _| {
            let Some(index) = pending.iter().position(|job| job.id == id) else {
                invalid = true;
                return false;
            };
            let job = pending.remove(index).unwrap();
            let (class, slot) = match &job.key {
                Key::Compute { .. } => ("compute", 0),
                Key::Graphics(_) => ("graphics", 1),
            };
            crate::native::lifecycle::event(|| format!("pso=owner_insert id={id} key={:?}", job.key));
            entries.insert(job.key, id);
            counts[slot] += 1;
            eprintln!("nvn: required native {class} READY id={id} pending={}; owner-installed executable, not gameplay acceptance", pending.len());
            true
        }).map_err(Error::Renderer)?;
        if invalid {
            return Err(Error::Argument);
        }
        Ok(())
    }

    pub(in crate::native::replay) fn reserve_required(
        &mut self,
        gpu: &mut vk::GameRenderer,
        key: &Key,
    ) -> Result<vk::NativePreparationPermit<Job>, Error> {
        crate::native::replay::live_compilation::workers().map_err(Error::Unsupported)?;
        self.require_anticipated(key)?;
        if let Some(job) = self.required.pending.iter().find(|job| &job.key == key) {
            return Err(Error::NativeCompilationPending(job.signal.clone()));
        }
        // One required consumer at a time bounds retained recipes and ensures
        // a failed active job always wakes every queue waiting for this session.
        if let Some(oldest) = self.required.pending.front() {
            return Err(Error::NativeCompilationPending(oldest.signal.clone()));
        }
        if self.required.compiler.is_none() {
            self.required.compiler = Some(
                gpu.begin_live_native_preparation()
                    .map_err(Error::Renderer)?,
            );
        }
        self.required
            .compiler
            .as_mut()
            .unwrap()
            .try_reserve()
            .map_err(Error::Renderer)?
            .ok_or(Error::Argument)
    }

    pub(super) fn required_contains(&self, key: &Key) -> bool {
        self.required.pending.iter().any(|job| &job.key == key)
    }

    pub(in crate::native::replay) fn submit_required(
        &mut self,
        permit: vk::NativePreparationPermit<Job>,
        key: Key,
        recipe: g::GraphicsPipelinePreparation,
        options: vk::NativePipelineOptions,
    ) -> Result<Arc<AtomicBool>, Error> {
        self.submit_required_program(permit, key, Program::Graphics { recipe }, options)
    }

    pub(in crate::native::replay) fn submit_required_compute(
        &mut self,
        permit: vk::NativePreparationPermit<Job>,
        key: Key,
        id: u64,
        product: Arc<metadata::Product>,
        options: vk::NativePipelineOptions,
    ) -> Result<Arc<AtomicBool>, Error> {
        self.submit_required_program(permit, key, Program::Compute { id, product }, options)
    }

    fn submit_required_program(
        &mut self,
        permit: vk::NativePreparationPermit<Job>,
        key: Key,
        program: Program,
        mut options: vk::NativePipelineOptions,
    ) -> Result<Arc<AtomicBool>, Error> {
        use vk::NativeComputeJob;
        options.specialization = Arc::from([]);
        options.cache_only = false;
        let signal = Arc::new(AtomicBool::new(false));
        let pressure = Arc::new(AtomicU64::new(0));
        let job = Job {
            program,
            options,
            signal: signal.clone(),
            pressure: pressure.clone(),
            required: Arc::new(AtomicBool::new(true)),
            ceiling: crate::native::replay::live_compilation::workers()
                .map_err(Error::Unsupported)?,
        };
        let id = job.id();
        let class = if job.graphics().is_some() {
            "graphics"
        } else {
            "compute"
        };
        self.required
            .compiler
            .as_mut()
            .ok_or(Error::Argument)?
            .submit_reserved(permit, job)
            .map_err(Error::Renderer)?;
        self.required.pending.push_back(Pending {
            id,
            key,
            signal: signal.clone(),
            pressure,
            serviced: None,
        });
        eprintln!(
            "nvn: required native {class} QUEUED id={id} pending={}; consuming command not issued",
            self.required.pending.len()
        );
        Ok(signal)
    }
}
