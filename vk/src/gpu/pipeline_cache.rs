//! Driver compilation data, not pipeline recipes: this speeds later creation,
//! but cannot make unseen graphics state ready before its first use.
mod artifact;
pub use artifact::{DeviceArtifacts, DomainVerification};
mod initialization;
mod mapped;
mod mirror;
mod progress;
pub(in crate::gpu) mod retry;
use std::{
    path::Path,
    sync::{
        Arc, Mutex, OnceLock, RwLock,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread::JoinHandle,
    time::Duration,
};

use super::{adapter::Adapter, instance::Loaded};
use ash::vk;

// A complete game archive already exceeds 256 MiB of real driver data. This
// multi-GiB corruption/allocation guard is shared by load and save, not an
// eviction policy which throws away successful native compilation.
const MAX_BLOB: u64 = 8 * 1024 * 1024 * 1024;
const ENVELOPE_BYTES: u64 = 24;
const MAGIC: &[u8; 8] = b"ZVKPC001";

struct State {
    handle: vk::PipelineCache,
    generation: AtomicU64,
    initial: Option<initialization::Seed>,
}

// Default VkPipelineCache flags give creation internal driver synchronization.
// Read leases allow concurrent creation; exclusive leases isolate snapshots and
// destruction. Never add EXTERNALLY_SYNCHRONIZED_BIT to these cache handles.
pub(super) struct PipelineCache {
    state: Arc<RwLock<State>>,
    progress: progress::Progress,
    worker: Mutex<Option<(mpsc::Sender<()>, JoinHandle<()>)>>,
    artifact_location: Option<(std::path::PathBuf, vk::PhysicalDeviceProperties)>,
    utility: OnceLock<Box<PipelineCache>>,
    qualification: Option<artifact::Member>,
    capture_imports: bool,
}

impl PipelineCache {
    pub(super) fn open(
        loaded: &Loaded,
        adapter: &Adapter,
        device: &ash::Device,
        directory: Option<&Path>,
    ) -> Self {
        let (name, p, _) = unsafe { cache_identity(loaded.instance(), adapter.physical) };
        Self::open_path(device, directory.map(|d| d.join(name)), Some(p), true)
    }

    fn open_path(
        device: &ash::Device,
        path: Option<std::path::PathBuf>,
        properties: Option<vk::PhysicalDeviceProperties>,
        artifacts: bool,
    ) -> Self {
        eprintln!(
            "vk.pipeline_cache seed=deferred path={}; driver cache created only at its first pipeline consumer",
            path.as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "memory-only".into()),
        );
        let state = Arc::new(RwLock::new(State {
            handle: vk::PipelineCache::null(),
            generation: AtomicU64::new(0),
            initial: Some(initialization::Seed {
                path: path.clone(),
                properties,
            }),
        }));
        let progress = progress::Progress::default();
        let artifact_location = artifacts
            .then(|| {
                path.as_ref()
                    .zip(properties)
                    .map(|(path, p)| (path.with_extension("artifacts"), p))
            })
            .flatten();
        let worker = {
            let (tx, rx) = mpsc::channel();
            let state = state.clone();
            let progress = progress.clone();
            let device = device.clone();
            match std::thread::Builder::new()
                .name("vk-pipeline-cache".into())
                .spawn(move || {
                    let mut saved = 0;
                    loop {
                        let stopping = !matches!(
                            rx.recv_timeout(Duration::from_secs(10)),
                            Err(mpsc::RecvTimeoutError::Timeout)
                        );
                        progress.report();
                        let snapshot = path.as_ref().and_then(|path| {
                            match mirror::Mirror::capture(&device, &state, saved, path) {
                                Ok(snapshot) => snapshot,
                                Err(error) => {
                                    eprintln!("vk.pipeline_cache snapshot failed={error:?}");
                                    None
                                }
                            }
                        });
                        if let (Some(path), Some((generation, snapshot))) = (path.as_ref(), snapshot) {
                            match snapshot.persist() {
                                Ok(bytes) => {
                                    saved = generation;
                                    eprintln!(
                                        "vk.pipeline_cache saved_bytes={bytes} creations={generation} storage=file-mapped anonymous_snapshot_bytes=0"
                                    );
                                }
                                Err(error) => eprintln!(
                                    "vk.pipeline_cache save failed path={} error={error}",
                                    path.display()
                                ),
                            }
                        }
                        if stopping {
                            break;
                        }
                    }
                }) {
                Ok(worker) => Some((tx, worker)),
                Err(error) => {
                    eprintln!("vk.pipeline_cache progress/persistence worker unavailable={error}");
                    None
                }
            }
        };
        Self {
            state,
            progress,
            worker: Mutex::new(worker),
            artifact_location,
            utility: OnceLock::new(),
            qualification: None,
            capture_imports: false,
        }
    }

    pub(super) fn create_graphics_traced(
        &self,
        device: &ash::Device,
        infos: &[vk::GraphicsPipelineCreateInfo<'_>],
        trace_id: Option<usize>,
        cache_only: bool,
    ) -> Result<Vec<vk::Pipeline>, (Vec<vk::Pipeline>, vk::Result)> {
        if let Some(member) = &self.qualification {
            member
                .require_probe(cache_only)
                .map_err(|error| (Vec::new(), error))?;
        }
        use platform::frame_trace as trace;
        let mut feedback = vec![vk::PipelineCreationFeedback::default(); infos.len()];
        let mut feedback_infos: Vec<_> = feedback
            .iter_mut()
            .map(|feedback| {
                vk::PipelineCreationFeedbackCreateInfo::default()
                    .pipeline_creation_feedback(feedback)
            })
            .collect();
        let mut instrumented: Vec<_> = infos
            .iter()
            .copied()
            .zip(&mut feedback_infos)
            .map(|(info, feedback)| info.push_next(feedback))
            .collect();
        let state = self.creation_state(device);
        let call = self.progress.begin("graphics", infos.len());
        let trace = trace_id
            .filter(|_| trace::event_enabled("nvn_graphics_pso"))
            .map(|pso| (pso, trace::now_ns()));
        let result = unsafe { device.create_graphics_pipelines(state.handle, &instrumented, None) };
        let result = retry::retry_batch(
            device,
            "graphics",
            &mut instrumented,
            result,
            |infos| unsafe { device.create_graphics_pipelines(state.handle, infos, None) },
        );
        let result = match &self.qualification {
            Some(member) => member.accept(device, state.handle, &feedback, result),
            None => result,
        };
        if let Some((pso, begin_ns)) = trace {
            let end_ns = trace::now_ns();
            let [valid, app_hits] = feedback.iter().fold([0, 0], |[valid, hits], f| {
                use vk::PipelineCreationFeedbackFlags as F;
                let hit = f
                    .flags
                    .contains(F::VALID | F::APPLICATION_PIPELINE_CACHE_HIT);
                [
                    valid + u32::from(f.flags.contains(F::VALID)),
                    hits + u32::from(hit),
                ]
            });
            let error = result.as_ref().err().map(|(_, error)| error.as_raw());
            trace::event(
                "nvn_graphics_pso",
                format_args!(
                    "phase=driver_return pso={pso} begin_ns={begin_ns} end_ns={end_ns} cache_only={cache_only} feedback_valid={valid} app_hits={app_hits} error={error:?}"
                ),
            );
        }
        if result.is_ok() {
            self.record_mutation(
                &state,
                &feedback,
                Some(cache_only),
                infos.iter().map(|info| info.flags),
            );
        }
        if matches!(&result, Err((_, vk::Result::PIPELINE_COMPILE_REQUIRED))) && cache_only {
            call.cache_probe_miss();
        } else {
            call.finish(result.is_ok());
        }
        result
    }

    pub(super) fn create_compute(
        &self,
        device: &ash::Device,
        infos: &[vk::ComputePipelineCreateInfo<'_>],
        cache_only: Option<bool>,
    ) -> Result<Vec<vk::Pipeline>, (Vec<vk::Pipeline>, vk::Result)> {
        if let Some(member) = &self.qualification {
            member
                .require_probe(cache_only == Some(true))
                .map_err(|error| (Vec::new(), error))?;
        }
        let mut feedback = vec![vk::PipelineCreationFeedback::default(); infos.len()];
        let mut feedback_infos: Vec<_> = feedback
            .iter_mut()
            .map(|feedback| {
                vk::PipelineCreationFeedbackCreateInfo::default()
                    .pipeline_creation_feedback(feedback)
            })
            .collect();
        let mut instrumented: Vec<_> = infos
            .iter()
            .copied()
            .zip(&mut feedback_infos)
            .map(|(info, feedback)| info.push_next(feedback))
            .collect();
        let fail_on_compile = vk::PipelineCreateFlags::FAIL_ON_PIPELINE_COMPILE_REQUIRED;
        let guard_added = cache_only.is_none()
            && platform::replay_cache_only()
            && infos
                .iter()
                .any(|info| !info.flags.contains(fail_on_compile));
        if guard_added {
            // The compute utility path uses legacy flags (unlike graphics).
            for info in &mut instrumented {
                info.flags |= fail_on_compile;
            }
        }
        let state = self.creation_state(device);
        let call = self.progress.begin("compute", infos.len());
        let result = unsafe { device.create_compute_pipelines(state.handle, &instrumented, None) };
        let result = retry::retry_batch(
            device,
            "compute",
            &mut instrumented,
            result,
            |infos| unsafe { device.create_compute_pipelines(state.handle, infos, None) },
        );
        let result = match &self.qualification {
            Some(member) => member.accept(device, state.handle, &feedback, result),
            None => result,
        };
        if result.is_ok() && !guard_added {
            self.record_mutation(
                &state,
                &feedback,
                cache_only,
                infos.iter().map(|info| info.flags),
            );
        }
        if matches!(&result, Err((_, vk::Result::PIPELINE_COMPILE_REQUIRED))) && guard_added {
            eprintln!(
                "replay.cache_only miss owner=vulkan_utility_compute error=PIPELINE_COMPILE_REQUIRED"
            );
            call.cache_probe_miss();
        } else {
            call.finish(result.is_ok());
        }
        result
    }

    fn record_mutation(
        &self,
        state: &State,
        feedback: &[vk::PipelineCreationFeedback],
        cache_only: Option<bool>,
        flags: impl Iterator<Item = vk::PipelineCreateFlags>,
    ) {
        use vk::PipelineCreationFeedbackFlags as F;
        if self.qualification.is_some() {
            return;
        }
        let hit = F::VALID | F::APPLICATION_PIPELINE_CACHE_HIT;
        let updates = match cache_only {
            Some(false) => feedback
                .iter()
                .filter(|item| !item.flags.contains(hit))
                .count(),
            // A normal probe may import real compiler products from the
            // driver's private cache. Capture those before verification,
            // without ever writing from an explicit replay-only check.
            Some(true) if self.capture_imports && !platform::replay_cache_only() => feedback
                .iter()
                .filter(|item| item.flags.contains(F::VALID) && !item.flags.contains(hit))
                .count(),
            Some(true) => 0,
            None => feedback
                .iter()
                .zip(flags)
                .filter(|(item, flags)| {
                    !flags.contains(vk::PipelineCreateFlags::FAIL_ON_PIPELINE_COMPILE_REQUIRED)
                        && !item.flags.contains(hit)
                })
                .count(),
        };
        if updates != 0 {
            state
                .generation
                .fetch_add(updates as u64, Ordering::Relaxed);
        }
    }

    // Logical owns the physical device; stop/join before destroying it. This
    // also covers initialization failure after Logical has been constructed.
    pub(super) fn destroy(&self, device: &ash::Device) {
        if let Some(utility) = self.utility.get() {
            utility.destroy(device);
        }
        if let Some((tx, worker)) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = tx.send(());
            if worker.join().is_err() {
                eprintln!("vk.pipeline_cache persistence worker panicked");
            }
        }
        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        unsafe { device.destroy_pipeline_cache(state.handle, None) };
        state.handle = vk::PipelineCache::null();
    }
}

unsafe fn cache_identity(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
) -> (String, vk::PhysicalDeviceProperties, vk::DriverId) {
    let mut id = vk::PhysicalDeviceIDProperties::default();
    let mut driver = vk::PhysicalDeviceDriverProperties::default();
    let mut properties = vk::PhysicalDeviceProperties2::default()
        .push_next(&mut id)
        .push_next(&mut driver);
    unsafe { instance.get_physical_device_properties2(physical, &mut properties) };
    let p = properties.properties;
    let name = format!(
        "v1-{:08x}-{:08x}-{:08x}-{}-{}-{}-{}.bin",
        p.vendor_id,
        p.device_id,
        p.driver_version,
        driver.driver_id.as_raw(),
        hex(&id.device_uuid),
        hex(&id.driver_uuid),
        hex(&p.pipeline_cache_uuid)
    );
    (name, p, driver.driver_id)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// Detect accidental corruption before opaque driver bytes reach Vulkan.
fn fingerprint(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    })
}
