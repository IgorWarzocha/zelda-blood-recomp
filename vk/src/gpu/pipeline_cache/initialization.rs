//! Historical guest data is not owned by startup's small host helpers.
use super::*;
use std::sync::RwLockReadGuard;

pub(super) struct Seed {
    pub(super) path: Option<std::path::PathBuf>,
    pub(super) properties: Option<vk::PhysicalDeviceProperties>,
}

impl Seed {
    fn open(self, device: &ash::Device) -> vk::PipelineCache {
        let source = self
            .path
            .as_ref()
            .zip(self.properties.as_ref())
            .and_then(|(path, p)| match mapped::Source::open(path, p) {
                Ok(source) => Some(source),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => {
                    eprintln!(
                        "vk.pipeline_cache rejected path={} error={error}",
                        path.display()
                    );
                    None
                }
            });
        // The mapping lives through creation; the driver owns any retained
        // copy. Do not describe a mapped input as zero resident driver memory.
        let initial = source.as_ref().map(mapped::Source::payload).unwrap_or(&[]);
        let result = unsafe {
            device.create_pipeline_cache(
                &vk::PipelineCacheCreateInfo::default().initial_data(initial),
                None,
            )
        };
        let (handle, seeded) = match result {
            Ok(handle) => (handle, initial.len()),
            Err(error) => {
                eprintln!("vk.pipeline_cache create failed={error:?}; retrying empty");
                let handle = unsafe {
                    device.create_pipeline_cache(&vk::PipelineCacheCreateInfo::default(), None)
                }
                .unwrap_or_else(|error| {
                    eprintln!("vk.pipeline_cache unavailable={error:?}; uncached compilation");
                    vk::PipelineCache::null()
                });
                (handle, 0)
            }
        };
        eprintln!(
            "vk.pipeline_cache loaded_bytes={seeded} path={} storage={} anonymous_snapshot_bytes=0; driver-owned seed memory retained until cache destruction",
            self.path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "memory-only".into()),
            if seeded == 0 { "empty" } else { "file-mapped" },
        );
        handle
    }
}

impl PipelineCache {
    pub(super) fn creation_state(&self, device: &ash::Device) -> RwLockReadGuard<'_, State> {
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        if state.initial.is_none() {
            return state;
        }
        drop(state);
        {
            let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
            if let Some(initial) = state.initial.take() {
                state.handle = initial.open(device);
            }
        }
        self.state.read().unwrap_or_else(|e| e.into_inner())
    }

    /// Fixed backend helpers and host overlays never need historical guest IR.
    pub(in crate::gpu) fn utility(&self, device: &ash::Device) -> &PipelineCache {
        self.utility.get_or_init(|| {
            let (path, properties) = self
                .artifact_location
                .as_ref()
                .map_or((None, None), |(directory, p)| {
                    (Some(directory.with_extension("utility.bin")), Some(*p))
                });
            Box::new(Self::open_path(device, path, properties, false))
        })
    }
}
