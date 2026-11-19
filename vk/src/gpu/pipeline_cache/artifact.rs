//! Archive preparation retains one job's driver cache, not every historical
//! shader's driver IR. Installed pipelines retain their own real native owners.
use super::*;

type Location = (std::path::PathBuf, vk::PhysicalDeviceProperties);

/// Driver data for one pipeline creation at a time. No global cache, queue
/// or worker is created on the caller's device.
pub struct DeviceArtifacts(Location);

impl DeviceArtifacts {
    /// # Safety
    /// `physical` must belong to `instance`. Use only with its logical device.
    pub unsafe fn new(instance: &ash::Instance, physical: vk::PhysicalDevice, dir: &Path) -> Self {
        let (name, p) = unsafe { cache_identity(instance, physical) };
        Self((dir.join(name).with_extension("artifacts"), p))
    }

    pub(in crate::gpu) fn job<'a>(
        &self,
        device: &'a ash::Device,
        key: &[u8; 32],
    ) -> Result<ArtifactCache<'a>, vk::Result> {
        ArtifactCache::open(device, Some(&self.0), key, Default::default())
    }

    pub(in crate::gpu) fn shaders<'a, 's>(
        &self,
        device: &'a ash::Device,
        stages: impl IntoIterator<Item = (vk::ShaderStageFlags, &'s [u32])>,
    ) -> Result<ArtifactCache<'a>, vk::Result> {
        self.job(device, &shader_bucket(stages))
    }
}

pub(in crate::gpu) struct ArtifactCache<'a> {
    cache: PipelineCache,
    device: &'a ash::Device,
    path: Option<std::path::PathBuf>,
    seeded_bytes: usize,
}

impl PipelineCache {
    /// A bucket for driver data, never an executable identity. Vulkan checks
    /// the complete create info even when different states share this cache.
    pub(in crate::gpu) fn shader_artifact<'a, 's>(
        &self,
        device: &'a ash::Device,
        stages: impl IntoIterator<Item = (vk::ShaderStageFlags, &'s [u32])>,
    ) -> Result<ArtifactCache<'a>, crate::Error> {
        self.artifact(device, &shader_bucket(stages))
    }

    pub(in crate::gpu) fn artifact<'a>(
        &self,
        device: &'a ash::Device,
        fingerprint: &[u8; 32],
    ) -> Result<ArtifactCache<'a>, crate::Error> {
        ArtifactCache::open(
            device,
            self.artifact_location.as_ref(),
            fingerprint,
            self.progress.clone(),
        )
        .map_err(|e| crate::Error::PipelineCreate { result: e.as_raw() })
    }
}

fn shader_bucket<'s>(
    stages: impl IntoIterator<Item = (vk::ShaderStageFlags, &'s [u32])>,
) -> [u8; 32] {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    let mut words = 0u64;
    for (stage, spirv) in stages {
        stage.hash(&mut hash);
        spirv.hash(&mut hash);
        words = words.saturating_add(spirv.len() as u64);
    }
    let mut key = [0; 32];
    key[..8].copy_from_slice(b"shader01");
    key[8..16].copy_from_slice(&hash.finish().to_le_bytes());
    key[16..24].copy_from_slice(&words.to_le_bytes());
    key
}

impl<'a> ArtifactCache<'a> {
    fn open(
        device: &'a ash::Device,
        location: Option<&Location>,
        fingerprint: &[u8; 32],
        progress: progress::Progress,
    ) -> Result<Self, vk::Result> {
        let path =
            location.map(|(directory, _)| directory.join(format!("{}.bin", hex(fingerprint))));
        let source = path.as_ref().zip(location)
            .and_then(|(path, (_, properties))| match mapped::Source::open(path, properties) {
                Ok(source) => Some(source),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => {
                    eprintln!("vk.pipeline_cache artifact rejected path={} error={error}; cold job remains explicit", path.display());
                    None
                }
            });
        let initial = source.as_ref().map(mapped::Source::payload).unwrap_or(&[]);
        let seeded_bytes = initial.len();
        let handle = unsafe {
            device.create_pipeline_cache(
                &vk::PipelineCacheCreateInfo::default().initial_data(initial),
                None,
            )
        }?;
        drop(source);
        Ok(ArtifactCache {
            cache: PipelineCache {
                state: Arc::new(RwLock::new(State {
                    handle,
                    generation: AtomicU64::new(0),
                    initial: None,
                })),
                progress,
                worker: Mutex::new(None),
                artifact_location: None,
                utility: OnceLock::new(),
            },
            device,
            path,
            seeded_bytes,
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
        let mut saved_bytes = None;
        if let Some(path) = self.path.as_ref() {
            let state = self.cache.state.read().unwrap_or_else(|e| e.into_inner());
            if state.generation.load(Ordering::Relaxed) != 0 {
                let result = mapped::Snapshot::capture(self.device, state.handle, path)
                    .and_then(mapped::Snapshot::persist);
                match result {
                    Ok(bytes) => saved_bytes = Some(bytes),
                    Err(error) => eprintln!(
                        "vk.pipeline_cache artifact save failed path={} error={error}; installed pipeline retained, previous complete cache unchanged",
                        path.display()
                    ),
                }
            }
        }
        static RETIRED: AtomicU64 = AtomicU64::new(0);
        let count = RETIRED.fetch_add(1, Ordering::Relaxed) + 1;
        let sample = count <= 8 || count.is_power_of_two();
        let before = sample.then(platform::memory::memory_pressure).flatten();
        self.cache.destroy(self.device);
        if sample {
            eprintln!(
                "vk.pipeline_cache artifact_retired jobs={count} seeded_bytes={} saved_bytes={saved_bytes:?} rss_before={:?} rss_after={:?}; driver cache destroyed, executable lifetime independent",
                self.seeded_bytes,
                before.and_then(|p| p.rss_bytes),
                platform::memory::memory_pressure().and_then(|p| p.rss_bytes),
            );
        }
    }
}
