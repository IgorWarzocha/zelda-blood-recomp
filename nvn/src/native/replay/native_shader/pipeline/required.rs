//! Required executables park their consumer, never substitute an optional PSO.
use super::*;
use crate::native::{Error, replay::native_shader::metadata};
use std::{collections::VecDeque, sync::atomic::AtomicBool};

pub(in crate::native::replay) struct Job {
    recipe: g::GraphicsPipelinePreparation,
    options: vk::NativePipelineOptions,
    signal: Arc<AtomicBool>,
    _products: Vec<Arc<metadata::Product>>,
}

impl vk::NativeComputeJob for Job {
    fn id(&self) -> u64 {
        self.recipe.id
    }
    fn spirv(&self) -> &[u32] {
        &[]
    }
    fn bindings(&self) -> &[g::DescriptorBinding] {
        &self.recipe.bindings
    }
    fn options(&self) -> vk::NativePipelineOptions {
        self.options.clone()
    }
    fn graphics(&self) -> Option<&g::GraphicsPipelinePreparation> {
        Some(&self.recipe)
    }
    fn spirv_words(&self) -> usize {
        self.recipe
            .stages
            .iter()
            .map(|stage| stage.spirv.len())
            .sum()
    }
    fn completion_signal(&self) -> Option<Arc<AtomicBool>> {
        Some(self.signal.clone())
    }
}

struct Pending {
    id: u64,
    key: Key,
    signal: Arc<AtomicBool>,
}

#[derive(Default)]
pub(super) struct Required {
    compiler: Option<vk::NativeComputePreparationSession<Job>>,
    pending: VecDeque<Pending>,
}

impl Pipelines {
    pub(in crate::native::replay) fn poll_required(
        &mut self,
        gpu: &mut vk::GameRenderer,
    ) -> Result<usize, Error> {
        let required = &mut self.required;
        let Some(compiler) = &mut required.compiler else {
            return Ok(0);
        };
        let pending = &mut required.pending;
        let entries = &mut self.entries;
        let mut invalid = false;
        let installed = compiler.poll(gpu, |_, id, _, _| {
            let Some(index) = pending.iter().position(|job| job.id == id) else {
                invalid = true;
                return false;
            };
            let job = pending.remove(index).unwrap();
            entries.insert(job.key, id);
            eprintln!("nvn: required native graphics READY id={id} pending={}; owner-installed executable, not gameplay acceptance", pending.len());
            true
        }).map_err(Error::Renderer)?;
        if invalid {
            return Err(Error::Argument);
        }
        Ok(installed)
    }

    pub(in crate::native::replay) fn reserve_required(
        &mut self,
        gpu: &mut vk::GameRenderer,
        key: &Key,
    ) -> Result<vk::NativePreparationPermit<Job>, Error> {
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

    pub(in crate::native::replay) fn submit_required(
        &mut self,
        permit: vk::NativePreparationPermit<Job>,
        key: Key,
        recipe: g::GraphicsPipelinePreparation,
        mut options: vk::NativePipelineOptions,
        products: Vec<Arc<metadata::Product>>,
    ) -> Result<Arc<AtomicBool>, Error> {
        options.specialization = Arc::from([]);
        options.cache_only = false;
        let id = recipe.id;
        let signal = Arc::new(AtomicBool::new(false));
        self.required
            .compiler
            .as_mut()
            .ok_or(Error::Argument)?
            .submit_reserved(
                permit,
                Job {
                    recipe,
                    options,
                    signal: signal.clone(),
                    _products: products,
                },
            )
            .map_err(Error::Renderer)?;
        self.required.pending.push_back(Pending {
            id,
            key,
            signal: signal.clone(),
        });
        eprintln!(
            "nvn: required native graphics QUEUED id={id} pending={}; consuming command not issued",
            self.required.pending.len()
        );
        Ok(signal)
    }
}
