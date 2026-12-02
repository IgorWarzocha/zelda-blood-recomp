//! Shared immutable-product caches are independent of queue issue and ordered recipe capture.
use super::*;
use crate::graphics::pipeline_work::{DriverWork, Job, Words};
use std::sync::{
    Mutex, RwLock,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

#[derive(Default)]
struct ComputeCache {
    compute: HashMap<[u8; 32], Vec<InstalledCompute>>,
    installed_compute: VecDeque<([u8; 32], nvn::DescriptorLayout)>,
}

#[derive(Default)]
pub(in crate::graphics::guest_shaders) struct StableCache {
    pub native: Arc<NativeCache>,
    pub(in crate::graphics::guest_shaders) driver: DriverWork,
    compute: RwLock<ComputeCache>,
}

#[derive(Default)]
pub(in crate::graphics::guest_shaders) struct DirectoriesLock(
    RwLock<super::super::descriptors::Directories>,
);

impl DirectoriesLock {
    /// Read-only access for diagnostics (`stages.rs`) without taking a write lock.
    pub fn lock(
        &self,
    ) -> std::sync::LockResult<std::sync::RwLockReadGuard<'_, super::super::descriptors::Directories>>
    {
        self.0.read()
    }

    pub fn read(
        &self,
    ) -> std::sync::LockResult<std::sync::RwLockReadGuard<'_, super::super::descriptors::Directories>>
    {
        self.0.read()
    }

    pub fn write(
        &self,
    ) -> std::sync::LockResult<
        std::sync::RwLockWriteGuard<'_, super::super::descriptors::Directories>,
    > {
        self.0.write()
    }
}

#[derive(Default)]
pub(in crate::graphics::guest_shaders) struct NativeCache {
    pub directories: DirectoriesLock,
    pub native_rows: NativeRows,
    /// Resolved declared-window products shared by every stage site.
    pub(super) windows: super::publication::SharedWindows,
    constants: Mutex<VecDeque<([u8; 32], PhysicalSlice)>>,
}

#[derive(Default)]
pub(in crate::graphics::guest_shaders) struct NativeRows {
    classified: AtomicU64,
    lent: AtomicU64,
    expanded: AtomicU64,
    complete: [AtomicU64; 6],
}

impl NativeRows {
    pub fn classified(&self, rows: usize) {
        self.classified.fetch_add(rows as u64, Ordering::Relaxed);
    }
    pub fn lent(&self, rows: usize) {
        self.lent.fetch_add(rows as u64, Ordering::Relaxed);
    }
    pub fn expanded(&self, rows: usize) {
        self.expanded.fetch_add(rows as u64, Ordering::Relaxed);
    }
    pub fn complete_page(&self, rows: usize) {
        self.complete[0].fetch_add(1, Ordering::Relaxed);
        self.complete[1].fetch_add(rows as u64, Ordering::Relaxed);
    }
    pub fn complete_build(&self, rows: usize) {
        self.complete[2].fetch_add(1, Ordering::Relaxed);
        self.complete[3].fetch_add(rows as u64, Ordering::Relaxed);
    }
    pub fn complete_lend(&self, rows: usize) {
        self.complete[4].fetch_add(1, Ordering::Relaxed);
        self.complete[5].fetch_add(rows as u64, Ordering::Relaxed);
    }
    pub fn complete_totals(&self) -> [u64; 6] {
        std::array::from_fn(|i| self.complete[i].load(Ordering::Relaxed))
    }
    pub fn totals(&self) -> (u64, u64, u64) {
        (
            self.classified.load(Ordering::Relaxed),
            self.lent.load(Ordering::Relaxed),
            self.expanded.load(Ordering::Relaxed),
        )
    }
}

impl NativeCache {
    pub fn constant(
        &self,
        source: &n::Source,
        offset: usize,
        len: usize,
        device: &Device,
    ) -> Result<PhysicalSlice, BootFault> {
        cached(
            &mut *self.constants.lock().map_err(fault)?,
            source.identity(),
            || {
                let data = source
                    .code()
                    .get(offset..offset + len)
                    .ok_or_else(|| fault("source constant-bank span"))?;
                // Cached across frames in `NativeCache::constants` and `CachedPacket::static_uses`:
                // must use compact retained pages, never 1 MiB transient upload pages.
                device.retained_constant(data).map_err(fault)
            },
        )
    }
}

struct InstalledCompute {
    layout: nvn::DescriptorLayout,
    pipeline: Pipeline,
    startup: AtomicBool,
}

impl StableCache {
    pub(in crate::graphics::guest_shaders) fn compute_pipeline(
        &self,
        device: &Device,
        artifact: &Arc<n::Artifact>,
        stage_layout: &nvn::DescriptorLayout,
        stage: nvn::graphics::DeviceShaderStage<'_>,
    ) -> Result<Pipeline, BootFault> {
        let identity = artifact.fingerprint;
        let schema = stage_layout.compute_schema(device.caps());
        {
            let cache = self.compute.read().unwrap();
            if let Some(installed) = cache.compute.get(&identity).and_then(|entries| {
                entries
                    .iter()
                    .find(|entry| entry.layout.same_owner(&schema) || entry.layout == schema)
            }) {
                if installed.startup.load(Ordering::Relaxed)
                    && installed.startup.swap(false, Ordering::Relaxed)
                {
                    eprintln!(
                        "native.startup compute PSO consumed artifact={}",
                        super::startup::hex(identity)
                    );
                }
                return Ok(installed.pipeline.clone());
            }
        }
        let compiler = device.pipeline_compiler();
        let (pipeline, job) = compiler
            .defer_compute_artifact(
                Words(artifact.clone()),
                &stage,
                &schema,
                &artifact.fingerprint,
            )
            .map_err(fault)?;
        if platform::frame_trace::event_enabled("nvn_compute_pso") {
            platform::frame_trace::event(
                "nvn_compute_pso",
                format_args!(
                    "phase=request pso={} words={} artifact={}",
                    pipeline.identity(),
                    artifact.spirv.len(),
                    super::startup::hex(identity),
                ),
            );
        }
        self.driver.start(
            Job::Compute(job),
            compiler.caps().pipeline_cache_control,
            None,
        )?;
        self.publish_compute(identity, schema, pipeline.clone(), false);
        Ok(pipeline)
    }

    pub(in crate::graphics::guest_shaders) fn publish_compute(
        &self,
        identity: [u8; 32],
        layout: nvn::DescriptorLayout,
        pipeline: Pipeline,
        startup: bool,
    ) {
        let mut cache = self.compute.write().unwrap();
        let entries = cache.compute.entry(identity).or_default();
        if entries.iter().any(|entry| entry.layout == layout) {
            return;
        }
        entries.push(InstalledCompute {
            layout: layout.clone(),
            pipeline,
            startup: AtomicBool::new(startup),
        });
        cache.installed_compute.push_back((identity, layout));
        if cache.installed_compute.len() > CACHE_ENTRIES {
            let (identity, layout) = cache.installed_compute.pop_front().unwrap();
            let entries = cache.compute.get_mut(&identity).unwrap();
            entries.retain(|entry| !entry.layout.same_owner(&layout));
            if entries.is_empty() {
                cache.compute.remove(&identity);
            }
        }
    }
}
const CACHE_ENTRIES: usize = 256;

fn cached<K: Eq, V: Clone>(
    cache: &mut VecDeque<(K, V)>,
    key: K,
    create: impl FnOnce() -> Result<V, BootFault>,
) -> Result<V, BootFault> {
    let entry = if let Some(index) = cache.iter().position(|(candidate, _)| *candidate == key) {
        cache.remove(index).unwrap()
    } else {
        (key, create()?)
    };
    let value = entry.1.clone();
    cache.push_front(entry);
    if cache.len() > CACHE_ENTRIES {
        cache.pop_back();
    }
    Ok(value)
}
