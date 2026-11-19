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
        self.options.clone()
    }

    fn artifact_fingerprint(&self) -> Option<[u8; 32]> {
        Some(self.variant.artifact.fingerprint)
    }
}

struct Pending {
    key: native_shader::pipeline::Key,
    source: [u8; 32],
    fingerprint: [u8; 32],
}

fn digest(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[derive(Default)]
struct Receipts {
    pending: HashMap<u64, Pending>,
    keys: HashSet<native_shader::pipeline::Key>,
    compiled: usize,
    failure: Option<Error>,
}

impl Receipts {
    fn observer<'a>(
        &'a mut self,
        executor: &'a mut Executor,
        receiving_sources: bool,
        backpressured: bool,
    ) -> (
        &'a mut vk::GameRenderer,
        impl FnMut(&mut vk::GameRenderer, u64, usize, usize) -> bool + 'a,
    ) {
        let screen = &mut executor.preparation;
        let pipelines = &mut executor.programs.pipelines;
        let counts = &mut executor.native_pipeline_counts;
        (&mut executor.gpu, move |gpu, id, ready, total| {
            let Some(pending) = self.pending.remove(&id) else {
                self.failure = Some(Error::Argument.context("native preparation result ID"));
                return false;
            };
            pipelines.insert(pending.key, id);
            eprintln!(
                "nvn: prepared native compute installed program=0x{id:x} source={} fingerprint={}; exact executable identity, not GPU execution",
                digest(&pending.source),
                digest(&pending.fingerprint),
            );
            counts[0] += 1;
            self.compiled += 1;
            if let Some(screen) = screen.as_mut() {
                if let Err(error) =
                    screen.driver_progress(gpu, ready, total, receiving_sources, backpressured)
                {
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
    receiving_sources: bool,
    backpressured: bool,
    dependency: std::sync::Arc<preparation::jobs::Jobs>,
}

impl Session {
    pub(super) fn begin(
        executor: &mut Executor,
        dependency: std::sync::Arc<preparation::jobs::Jobs>,
    ) -> Result<Self, Error> {
        let options = native_shader::pipeline::compute_options(executor.gpu.native_capabilities());
        Ok(Self {
            driver: executor
                .gpu
                .begin_native_compute_preparation()
                .map_err(Error::Renderer)?,
            receipts: Receipts::default(),
            options,
            accepted: 0,
            receiving_sources: true,
            backpressured: false,
            dependency,
        })
    }

    pub(super) fn submit(
        &mut self,
        executor: &mut Executor,
        variant: ComputeVariant,
    ) -> Result<(), Error> {
        let key = native_shader::compute::key(
            &variant.artifact,
            &variant.declarations,
            executor.gpu.native_capabilities(),
        );
        if executor.programs.pipelines.contains_key(&key) || !self.receipts.keys.insert(key.clone())
        {
            return self.poll(executor);
        }
        let id = executor.id()?;
        self.receipts.pending.insert(
            id,
            Pending {
                key,
                source: variant.source,
                fingerprint: variant.artifact.fingerprint,
            },
        );
        let mut job = Job {
            id,
            variant,
            options: self.options.clone(),
        };
        loop {
            match self.driver.try_submit(job).map_err(Error::Renderer)? {
                None => {
                    self.accepted += 1;
                    self.backpressured = false;
                    break;
                }
                Some(returned) => {
                    job = returned;
                    self.backpressured = true;
                    self.wait_ready(executor)?;
                }
            }
        }
        self.poll(executor)
    }

    pub(super) fn poll(&mut self, executor: &mut Executor) -> Result<(), Error> {
        let (gpu, observer) =
            self.receipts
                .observer(executor, self.receiving_sources, self.backpressured);
        let result = self.driver.poll(gpu, observer);
        self.receipts.check(result)?;
        self.display(executor)
    }

    fn wait_ready(&mut self, executor: &mut Executor) -> Result<(), Error> {
        let (gpu, observer) =
            self.receipts
                .observer(executor, self.receiving_sources, self.backpressured);
        let result = self
            .driver
            .wait_ready(gpu, std::time::Duration::from_millis(50), observer);
        self.receipts.check(result)?;
        self.display(executor)
    }

    fn display(&self, executor: &mut Executor) -> Result<(), Error> {
        if let Some(cause) = self.dependency.failure() {
            return Err(Error::Unsupported(cause));
        }
        if let Some(screen) = executor.preparation.as_mut() {
            screen.set_driver_jobs(self.driver.progress());
            screen.driver_progress(
                &mut executor.gpu,
                self.receipts.compiled,
                self.accepted,
                self.receiving_sources,
                self.backpressured,
            )?;
        }
        Ok(())
    }

    pub(super) fn finish(mut self, executor: &mut Executor) -> Result<usize, Error> {
        self.receiving_sources = false;
        self.poll(executor)?;
        // Continue pumping the window while the last real driver jobs run.
        while self.receipts.compiled < self.accepted {
            self.wait_ready(executor)?;
        }
        let Self {
            driver,
            mut receipts,
            ..
        } = self;
        let (gpu, observer) = receipts.observer(executor, false, false);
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
