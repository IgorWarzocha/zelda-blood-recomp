//! Stream immutable compiler products to driver workers; publish IDs on the owner.
use super::*;
use std::collections::HashMap;

struct Job {
    id: u64,
    variant: ComputeVariant,
    options: vk::NativePipelineOptions,
}

impl vk::NativeComputeJob for Job {
    fn id(&self) -> u64 {
        self.id
    }

    fn spirv(&self) -> &[u32] {
        &self.variant.artifact.spirv
    }

    fn bindings(&self) -> &[vk::graphics::DescriptorBinding] {
        &self.variant.declarations
    }

    fn options(&self) -> vk::NativePipelineOptions {
        self.options
    }
}

#[derive(Default)]
struct Receipts {
    pending: HashMap<u64, Vec<u8>>,
    keys: HashSet<Vec<u8>>,
    compiled: usize,
    failure: Option<Error>,
}

impl Receipts {
    fn observer<'a>(
        &'a mut self,
        executor: &'a mut Executor,
    ) -> (
        &'a mut vk::GameRenderer,
        impl FnMut(&mut vk::GameRenderer, u64, usize, usize) -> bool + 'a,
    ) {
        let screen = &mut executor.preparation;
        let pipelines = &mut executor.native_pipelines;
        let counts = &mut executor.native_pipeline_counts;
        (&mut executor.gpu, move |gpu, id, ready, total| {
            let Some(key) = self.pending.remove(&id) else {
                self.failure = Some(Error::Argument.context("native preparation result ID"));
                return false;
            };
            pipelines.insert(key, id);
            counts[0] += 1;
            self.compiled += 1;
            if let Some(screen) = screen.as_mut() {
                if let Err(error) = screen.show(gpu, "AMPERE PIPELINES", ready, total) {
                    self.failure = Some(error);
                    return false;
                }
            }
            true
        })
    }

    fn check<T>(&mut self, result: Result<T, vk::Error>) -> Result<T, Error> {
        if let Some(error) = self.failure.take() {
            return Err(error);
        }
        result.map_err(Error::Renderer)
    }
}

pub(super) struct Session {
    driver: vk::NativeComputePreparationSession<Job>,
    receipts: Receipts,
    options: vk::NativePipelineOptions,
    accepted: usize,
}

impl Session {
    pub(super) fn begin(executor: &mut Executor) -> Result<Self, Error> {
        let options = vk::NativePipelineOptions {
            subgroup32: executor.gpu.native_capabilities().subgroup32_stages
                & vk::graphics::api::ShaderStageFlags::COMPUTE,
            ..Default::default()
        };
        Ok(Self {
            driver: executor
                .gpu
                .begin_native_compute_preparation()
                .map_err(Error::Renderer)?,
            receipts: Receipts::default(),
            options,
            accepted: 0,
        })
    }

    pub(super) fn submit(
        &mut self,
        executor: &mut Executor,
        variant: ComputeVariant,
    ) -> Result<(), Error> {
        let key = native_shader::compute::key(&variant.artifact, &variant.declarations);
        if executor.native_pipelines.contains_key(&key) || !self.receipts.keys.insert(key.clone()) {
            return self.poll(executor);
        }
        let id = executor.id()?;
        self.receipts.pending.insert(id, key);
        let mut job = Job {
            id,
            variant,
            options: self.options,
        };
        loop {
            match self.driver.try_submit(job).map_err(Error::Renderer)? {
                None => {
                    self.accepted += 1;
                    break;
                }
                Some(returned) => {
                    job = returned;
                    self.wait_ready(executor)?;
                }
            }
        }
        self.poll(executor)
    }

    pub(super) fn poll(&mut self, executor: &mut Executor) -> Result<(), Error> {
        let (gpu, observer) = self.receipts.observer(executor);
        let result = self.driver.poll(gpu, observer);
        self.receipts.check(result)?;
        Ok(())
    }

    fn wait_ready(&mut self, executor: &mut Executor) -> Result<(), Error> {
        let (gpu, observer) = self.receipts.observer(executor);
        let result = self
            .driver
            .wait_ready(gpu, std::time::Duration::from_millis(50), observer);
        self.receipts.check(result)?;
        executor.preparation_progress("AMPERE PIPELINES", self.receipts.compiled, self.accepted)
    }

    pub(super) fn finish(mut self, executor: &mut Executor) -> Result<usize, Error> {
        // Continue pumping the window while the last real driver jobs run.
        while self.receipts.compiled < self.accepted {
            self.wait_ready(executor)?;
        }
        let Self {
            driver,
            mut receipts,
            ..
        } = self;
        let (gpu, observer) = receipts.observer(executor);
        let result = driver.finish(gpu, observer);
        let installed = receipts.check(result)?;
        if !receipts.pending.is_empty() || installed != receipts.compiled {
            return Err(
                Error::Argument.context("native pipeline stream joined before installation")
            );
        }
        Ok(installed)
    }
}
