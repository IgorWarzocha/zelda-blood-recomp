//! Archive preparation retains one job's driver cache, not every historical
//! shader's driver IR. Installed pipelines retain their own real native owners.
use super::*;
mod active;
mod qualification;
mod store;
pub use active::DeviceArtifacts;
pub use qualification::DomainVerification;
pub(super) use qualification::Member;

struct ArtifactCache {
    cache: PipelineCache,
    device: ash::Device,
    store: Arc<store::Store>,
    key: [u8; 32],
    seeded_bytes: usize,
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

impl ArtifactCache {
    fn open(
        device: ash::Device,
        store: Arc<store::Store>,
        key: [u8; 32],
        witnesses: Option<Arc<Mutex<qualification::Witnesses>>>,
    ) -> Result<Self, vk::Result> {
        let source = store.load(&key).unwrap_or_else(|error| {
            eprintln!(
                "vk.pipeline_cache artifact rejected path={} bucket={} error={error}; cold job remains explicit",
                store.path.display(),
                hex(&key),
            );
            None
        });
        let initial = source
            .as_ref()
            .map_or(&[][..], |(_, bytes)| bytes.as_slice());
        let seeded_bytes = initial.len();
        let handle = unsafe {
            device.create_pipeline_cache(
                &vk::PipelineCacheCreateInfo::default().initial_data(initial),
                None,
            )
        }?;
        Ok(ArtifactCache {
            cache: PipelineCache {
                state: Arc::new(RwLock::new(State {
                    handle,
                    generation: AtomicU64::new(0),
                    initial: None,
                })),
                progress: Default::default(),
                worker: Mutex::new(None),
                artifact_location: None,
                utility: OnceLock::new(),
                capture_imports: !store.read_only,
                qualification: witnesses.map(|witnesses| Member {
                    witnesses,
                    key,
                    checksum: source.as_ref().map(|(checksum, _)| *checksum),
                    seeded_bytes,
                }),
            },
            device,
            store,
            key,
            seeded_bytes,
        })
    }
    pub(in crate::gpu) fn cache(&self) -> &PipelineCache {
        &self.cache
    }
}

impl Drop for ArtifactCache {
    fn drop(&mut self) {
        // All creates using this bucket have returned. Other buckets do not
        // need to stop while its final owner serializes the combined data.
        let snapshot = {
            let state = Arc::get_mut(&mut self.cache.state)
                .expect("artifact cache has no worker")
                .get_mut()
                .unwrap_or_else(|e| e.into_inner());
            (!self.store.read_only && state.generation.load(Ordering::Relaxed) != 0)
                .then(|| store::snapshot(&self.device, state.handle))
        };
        let saved_bytes = snapshot.and_then(|snapshot| {
            match snapshot.and_then(|bytes| self.store.save(&self.key, &bytes).map(|()| bytes.len())) {
                Ok(bytes) => Some(bytes),
                Err(error) => {
                    eprintln!(
                        "vk.pipeline_cache artifact save failed path={} bucket={} error={error}; installed pipeline retained, previous complete cache unchanged",
                        self.store.path.display(),
                        hex(&self.key),
                    );
                    None
                }
            }
        });
        static RETIRED: AtomicU64 = AtomicU64::new(0);
        let count = RETIRED.fetch_add(1, Ordering::Relaxed) + 1;
        let sample = count <= 8 || count.is_power_of_two();
        let before = sample.then(platform::memory::memory_pressure).flatten();
        self.cache.destroy(&self.device);
        if sample {
            eprintln!(
                "vk.pipeline_cache artifact_retired storage=sqlite read_only={} jobs={count} seeded_bytes={} saved_bytes={saved_bytes:?} rss_before={:?} rss_after={:?}; driver cache destroyed, executable lifetime independent",
                self.store.read_only,
                self.seeded_bytes,
                before.and_then(|p| p.rss_bytes),
                platform::memory::memory_pressure().and_then(|p| p.rss_bytes),
            );
        }
    }
}
