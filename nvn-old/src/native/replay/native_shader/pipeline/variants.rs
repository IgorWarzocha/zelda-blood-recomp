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
        let mut value = match self {
            Self::Compute { options, .. } | Self::Graphics { options, .. } => options.clone(),
        };
        value.cache_only = true;
        value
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
        let declined = &mut self.declined;
        let mut invalid = false;
        let mut rejected = Vec::new();
        compiler.poll_optional(gpu, |_, id, _, _, rejection| {
            let Some(key) = pending.remove(&id) else { invalid = true; return false; };
            if let Some(error) = rejection {
                rejected.push(key.clone());
                declined.insert(key, error);
                eprintln!("nvn: optional native state variant DECLINED id={id} pending={} reason={error:?}; exact generic retained, no retry this session", pending.len());
            } else {
                crate::native::lifecycle::event(|| format!("pso=owner_insert id={id} key={key:?}"));
                entries.insert(key, id);
                eprintln!("nvn: optional native state variant READY id={id} pending={}; owner-installed cache hit only", pending.len());
            }
            true
        }).map_err(Error::Renderer)?;
        for key in rejected {
            self.observe_declined_variant(&key);
        }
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
            && !self.declined.contains_key(key)
            && !self.pending.values().any(|pending| pending == key)
    }

    pub(in crate::native::replay) fn reserve_variant(
        &mut self,
        gpu: &mut vk::GameRenderer,
        key: &Key,
    ) -> Result<Option<vk::NativePreparationPermit<Job>>, Error> {
        if !self.wants_variant(key) {
            return Ok(None);
        }
        if self.compiler.is_none() {
            self.compiler = Some(
                gpu.begin_native_pipeline_variants()
                    .map_err(Error::Renderer)?,
            );
        }
        self.compiler
            .as_mut()
            .unwrap()
            .try_reserve()
            .map_err(Error::Renderer)
    }

    pub(in crate::native::replay) fn submit_variant(
        &mut self,
        permit: vk::NativePreparationPermit<Job>,
        key: Key,
        job: Job,
    ) -> Result<(), Error> {
        use vk::NativeComputeJob;
        let id = job.id();
        self.compiler
            .as_mut()
            .ok_or(Error::Argument)?
            .submit_reserved(permit, job)
            .map_err(Error::Renderer)?;
        self.pending.insert(id, key);
        eprintln!(
            "nvn: optional native state variant QUEUED id={id} pending={}; reserved actual scheduler slot before recipe construction, exact generic remains executable",
            self.pending.len()
        );
        Ok(())
    }
}
