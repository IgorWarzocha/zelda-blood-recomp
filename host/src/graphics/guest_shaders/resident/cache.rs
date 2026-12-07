//! Shared immutable-product caches are independent of queue issue and ordered recipe capture.
use super::*;
use crate::graphics::pipeline_work::{DriverWork, Job, Words};
use nvn::BindingLayout;
use std::sync::{
    Mutex, RwLock,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
struct ComputeCache {
    compute: HashMap<[u8; 32], Vec<InstalledCompute>>,
    installed_compute: VecDeque<([u8; 32], Arc<[BindingLayout]>)>,
}

#[derive(Default)]
pub(in crate::graphics::guest_shaders) struct StableCache {
    pub native: Arc<NativeCache>,
    pub(in crate::graphics::guest_shaders) driver: DriverWork,
    compute: RwLock<ComputeCache>,
}

#[derive(Default)]
pub(in crate::graphics::guest_shaders) struct NativeCache {
    constants: Mutex<VecDeque<([u8; 32], PhysicalSlice)>>,
    /// Single retained 4-byte `0u32` word used by ABI v5 mixed sampled+storage
    /// compute headers (`ImageMapSlice` pointing to element 0).
    zero_word: Mutex<Option<PhysicalSlice>>,
}

impl NativeCache {
    pub fn constant(
        &self,
        source: &n::Source,
        offset: usize,
        len: usize,
        device: &Device,
    ) -> Result<PhysicalSlice, BootFault> {
        let mut cache = self.constants.lock().map_err(fault)?;
        let key = source.identity();
        if let Some(index) = cache
            .iter()
            .position(|(candidate, slice)| *candidate == key && device.owns_physical(slice))
        {
            let entry = cache.remove(index).unwrap();
            let value = entry.1.clone();
            cache.push_front(entry);
            return Ok(value);
        }
        let data = source
            .code()
            .get(offset..offset + len)
            .ok_or_else(|| fault("source constant-bank span"))?;
        let value = device.retained_constant(data).map_err(fault)?;
        cache.push_front((key, value.clone()));
        if cache.len() > CACHE_ENTRIES {
            cache.pop_back();
        }
        Ok(value)
    }

    pub fn zero_word(&self, device: &Device) -> Result<PhysicalSlice, BootFault> {
        let mut slot = self.zero_word.lock().map_err(fault)?;
        if let Some(slice) = slot.as_ref()
            && device.owns_physical(slice)
        {
            return Ok(slice.clone());
        }
        let slice = device.retained_constant(&[0u8; 4]).map_err(fault)?;
        *slot = Some(slice.clone());
        Ok(slice)
    }
}

struct InstalledCompute {
    layout: Arc<[BindingLayout]>,
    pipeline: Pipeline,
    startup: AtomicBool,
}

impl StableCache {
    pub(in crate::graphics::guest_shaders) fn compute_pipeline(
        &self,
        device: &Device,
        artifact: &Arc<n::Artifact>,
        stage_layout: &[BindingLayout],
        stage: nvn::graphics::DeviceShaderStage<'_>,
    ) -> Result<Pipeline, BootFault> {
        let identity = artifact.fingerprint;
        let schema = BindingLayout::compute_schema(stage_layout, device.caps());
        {
            let cache = self.compute.read().unwrap();
            if let Some(installed) = cache.compute.get(&identity).and_then(|entries| {
                entries
                    .iter()
                    .find(|entry| Arc::ptr_eq(&entry.layout, &schema) || entry.layout == schema)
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
        layout: Arc<[BindingLayout]>,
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
            entries.retain(|entry| !Arc::ptr_eq(&entry.layout, &layout) && entry.layout != layout);
            if entries.is_empty() {
                cache.compute.remove(&identity);
            }
        }
    }
}

const CACHE_ENTRIES: usize = 256;
