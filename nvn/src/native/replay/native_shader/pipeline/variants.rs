//! Optional driver compilation never delays a semantically equivalent ready PSO.
use super::*;
use crate::native::Error;

pub(in crate::native::replay) enum Job {
    Compute {
        id: u64,
        artifact: Arc<n::Artifact>,
        bindings: Arc<[g::DescriptorBinding]>,
        options: vk::NativePipelineOptions,
    },
    Graphics {
        recipe: g::GraphicsPipelinePreparation,
        options: vk::NativePipelineOptions,
    },
}

impl vk::NativeComputeJob for Job {
    fn id(&self) -> u64 {
        match self {
            Self::Compute { id, .. } => *id,
            Self::Graphics { recipe, .. } => recipe.id,
        }
    }
    fn spirv(&self) -> &[u32] {
        match self {
            Self::Compute { artifact, .. } => &artifact.spirv,
            Self::Graphics { .. } => &[],
        }
    }
    fn bindings(&self) -> &[g::DescriptorBinding] {
        match self {
            Self::Compute { bindings, .. } => bindings,
            Self::Graphics { recipe, .. } => &recipe.bindings,
        }
    }
    fn options(&self) -> vk::NativePipelineOptions {
        match self {
            Self::Compute { options, .. } | Self::Graphics { options, .. } => options.clone(),
        }
    }
    fn graphics(&self) -> Option<&g::GraphicsPipelinePreparation> {
        match self {
            Self::Graphics { recipe, .. } => Some(recipe),
            _ => None,
        }
    }
    fn spirv_words(&self) -> usize {
        self.graphics().map_or_else(
            || self.spirv().len(),
            |recipe| recipe.stages.iter().map(|stage| stage.spirv.len()).sum(),
        )
    }
}

impl Pipelines {
    pub(in crate::native::replay) fn poll_variants(
        &mut self,
        gpu: &mut vk::GameRenderer,
    ) -> Result<(), Error> {
        let Some(compiler) = self.compiler.as_mut() else {
            return Ok(());
        };
        let pending = &mut self.pending;
        let entries = &mut self.entries;
        let mut invalid = false;
        compiler.poll(gpu, |_, id, _, _| {
            let Some(key) = pending.remove(&id) else { invalid = true; return false; };
            entries.insert(key, id);
            eprintln!("nvn: optional native state variant READY id={id} pending={}; owner-installed executable only, no guest completion implied", pending.len());
            true
        }).map_err(Error::Renderer)?;
        if invalid {
            return Err(Error::Argument);
        }
        Ok(())
    }

    pub(in crate::native::replay) fn wants_variant(&self, key: &Key) -> bool {
        let specialized = match key {
            Key::Compute { options, .. } => !options.specialization.is_empty(),
            Key::Graphics(key) => !key.options.specialization.is_empty(),
        };
        specialized
            && self.pending.len() < 4
            && !self.entries.contains_key(key)
            && !self.pending.values().any(|pending| pending == key)
    }

    pub(in crate::native::replay) fn queue_variant(
        &mut self,
        gpu: &mut vk::GameRenderer,
        key: Key,
        job: Job,
    ) -> Result<(), Error> {
        use vk::NativeComputeJob;
        if !self.wants_variant(&key) {
            return Ok(());
        }
        if self.compiler.is_none() {
            self.compiler = Some(
                gpu.begin_native_pipeline_variants()
                    .map_err(Error::Renderer)?,
            );
        }
        let id = job.id();
        if self
            .compiler
            .as_mut()
            .unwrap()
            .try_submit(job)
            .map_err(Error::Renderer)?
            .is_none()
        {
            self.pending.insert(id, key);
            eprintln!(
                "nvn: optional native state variant QUEUED id={id} pending={}; executing ready exact generic PSO until owner installs result",
                self.pending.len()
            );
        }
        Ok(())
    }
}
