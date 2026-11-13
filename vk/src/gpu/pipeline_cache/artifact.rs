//! Archive preparation retains one job's driver cache, not every historical
//! shader's driver IR. Installed pipelines retain their own real native owners.
use super::*;

pub(in crate::gpu) struct ArtifactCache<'a> {
    cache: PipelineCache,
    device: &'a ash::Device,
    path: Option<std::path::PathBuf>,
}

impl PipelineCache {
    pub(in crate::gpu) fn artifact<'a>(
        &self,
        device: &'a ash::Device,
        fingerprint: &[u8; 32],
    ) -> Result<ArtifactCache<'a>, crate::Error> {
        let path = self
            .artifact_location
            .as_ref()
            .map(|(directory, _)| directory.join(format!("{}.bin", hex(fingerprint))));
        let source = path.as_ref().zip(self.artifact_location.as_ref())
            .and_then(|(path, (_, properties))| match mapped::Source::open(path, properties) {
                Ok(source) => Some(source),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => {
                    eprintln!("vk.pipeline_cache artifact rejected path={} error={error}; cold job remains explicit", path.display());
                    None
                }
            });
        let initial = source.as_ref().map(mapped::Source::payload).unwrap_or(&[]);
        let handle = unsafe {
            device.create_pipeline_cache(
                &vk::PipelineCacheCreateInfo::default().initial_data(initial),
                None,
            )
        }
        .map_err(|error| crate::Error::PipelineCreate {
            result: error.as_raw(),
        })?;
        drop(source);
        Ok(ArtifactCache {
            cache: PipelineCache {
                state: Arc::new(RwLock::new(State {
                    handle,
                    generation: AtomicU64::new(0),
                    initial: None,
                })),
                progress: self.progress.clone(),
                worker: Mutex::new(None),
                artifact_location: None,
                utility: OnceLock::new(),
            },
            device,
            path,
        })
    }
}

impl ArtifactCache<'_> {
    pub(in crate::gpu) fn cache(&self) -> &PipelineCache {
        &self.cache
    }
}

impl Drop for ArtifactCache<'_> {
    fn drop(&mut self) {
        // Every create has returned. No live-cache merge or global stop-the-
        // world snapshot is needed; only this job can mutate its cache.
        if let Some(path) = self.path.as_ref() {
            let state = self.cache.state.read().unwrap_or_else(|e| e.into_inner());
            if state.generation.load(Ordering::Relaxed) != 0 {
                let result = mapped::Snapshot::capture(self.device, state.handle, path)
                    .and_then(mapped::Snapshot::persist);
                if let Err(error) = result {
                    eprintln!(
                        "vk.pipeline_cache artifact save failed path={} error={error}; installed pipeline retained, previous complete cache unchanged",
                        path.display()
                    );
                }
            }
        }
        self.cache.destroy(self.device);
    }
}
