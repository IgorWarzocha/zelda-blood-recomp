//! Driver compilation data, not pipeline recipes: this speeds later creation,
//! but cannot make unseen graphics state ready before its first use.
mod mapped;
mod mirror;
mod progress;
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, RwLock,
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
}

// Default VkPipelineCache flags give creation internal driver synchronization.
// Read leases allow concurrent creation; exclusive leases isolate snapshots and
// destruction. Never add EXTERNALLY_SYNCHRONIZED_BIT to these cache handles.
pub(super) struct PipelineCache {
    state: Arc<RwLock<State>>,
    progress: progress::Progress,
    worker: Mutex<Option<(mpsc::Sender<()>, JoinHandle<()>)>>,
}

impl PipelineCache {
    pub(super) fn open(
        loaded: &Loaded,
        adapter: &Adapter,
        device: &ash::Device,
        directory: Option<&Path>,
    ) -> Self {
        let mut id = vk::PhysicalDeviceIDProperties::default();
        let mut driver = vk::PhysicalDeviceDriverProperties::default();
        let mut properties = vk::PhysicalDeviceProperties2::default()
            .push_next(&mut id)
            .push_next(&mut driver);
        unsafe {
            loaded
                .instance()
                .get_physical_device_properties2(adapter.physical, &mut properties)
        };
        let p = properties.properties;
        let path = directory.map(|directory| {
            directory.join(format!(
                "v1-{:08x}-{:08x}-{:08x}-{}-{}-{}-{}.bin",
                p.vendor_id,
                p.device_id,
                p.driver_version,
                driver.driver_id.as_raw(),
                hex(&id.device_uuid),
                hex(&id.driver_uuid),
                hex(&p.pipeline_cache_uuid),
            ))
        });
        let initial = path
            .as_ref()
            .and_then(|path| match read_blob(path, &p) {
                Ok(bytes) => Some(bytes),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => {
                    eprintln!(
                        "vk.pipeline_cache rejected path={} error={error}",
                        path.display()
                    );
                    None
                }
            })
            .unwrap_or_default();
        let info = vk::PipelineCacheCreateInfo::default().initial_data(&initial);
        let result = unsafe { device.create_pipeline_cache(&info, None) };
        let (handle, seeded) = match result {
            Ok(handle) => (handle, initial.len()),
            Err(error) => {
                eprintln!("vk.pipeline_cache create failed={error:?}; retrying empty");
                (
                    unsafe {
                        device.create_pipeline_cache(&vk::PipelineCacheCreateInfo::default(), None)
                    }
                    .unwrap_or_else(|error| {
                        eprintln!("vk.pipeline_cache unavailable={error:?}; uncached compilation");
                        vk::PipelineCache::null()
                    }),
                    0,
                )
            }
        };
        eprintln!(
            "vk.pipeline_cache loaded_bytes={seeded} path={} (driver data, not preloaded pipelines)",
            path.as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "memory-only".into())
        );
        let state = Arc::new(RwLock::new(State {
            handle,
            generation: AtomicU64::new(0),
        }));
        let progress = progress::Progress::default();
        let worker = {
            let path = path.filter(|_| handle != vk::PipelineCache::null());
            let (tx, rx) = mpsc::channel();
            let state = state.clone();
            let progress = progress.clone();
            let device = device.clone();
            match std::thread::Builder::new()
                .name("vk-pipeline-cache".into())
                .spawn(move || {
                    let mut mirror = path.as_ref().and_then(|_| match mirror::Mirror::open(&device) {
                        Ok(mirror) => Some(mirror),
                        Err(error) => {
                            eprintln!("vk.pipeline_cache persistence mirror unavailable={error:?}; live creation retained, previous saved data unchanged");
                            None
                        }
                    });
                    let mut saved = 0;
                    loop {
                        let stopping = !matches!(
                            rx.recv_timeout(Duration::from_secs(10)),
                            Err(mpsc::RecvTimeoutError::Timeout)
                        );
                        progress.report();
                        let snapshot = path.as_ref().zip(mirror.as_mut()).and_then(|(path, mirror)| {
                            match mirror.capture(&state, saved, path) {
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
        }
    }

    pub(super) fn create_graphics(
        &self,
        device: &ash::Device,
        infos: &[vk::GraphicsPipelineCreateInfo<'_>],
    ) -> Result<Vec<vk::Pipeline>, (Vec<vk::Pipeline>, vk::Result)> {
        let call = self.progress.begin("graphics", infos.len());
        let mut feedback = vec![vk::PipelineCreationFeedback::default(); infos.len()];
        let mut feedback_infos: Vec<_> = feedback
            .iter_mut()
            .map(|feedback| {
                vk::PipelineCreationFeedbackCreateInfo::default()
                    .pipeline_creation_feedback(feedback)
            })
            .collect();
        let instrumented: Vec<_> = infos
            .iter()
            .copied()
            .zip(&mut feedback_infos)
            .map(|(info, feedback)| info.push_next(feedback))
            .collect();
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        let result = unsafe { device.create_graphics_pipelines(state.handle, &instrumented, None) };
        if result.is_ok() {
            state.generation.fetch_add(
                cache_updates(&feedback, infos.iter().map(|info| info.flags)),
                Ordering::Relaxed,
            );
        }
        call.finish(result.is_ok());
        result
    }

    pub(super) fn create_compute(
        &self,
        device: &ash::Device,
        infos: &[vk::ComputePipelineCreateInfo<'_>],
    ) -> Result<Vec<vk::Pipeline>, (Vec<vk::Pipeline>, vk::Result)> {
        let call = self.progress.begin("compute", infos.len());
        let mut feedback = vec![vk::PipelineCreationFeedback::default(); infos.len()];
        let mut feedback_infos: Vec<_> = feedback
            .iter_mut()
            .map(|feedback| {
                vk::PipelineCreationFeedbackCreateInfo::default()
                    .pipeline_creation_feedback(feedback)
            })
            .collect();
        let instrumented: Vec<_> = infos
            .iter()
            .copied()
            .zip(&mut feedback_infos)
            .map(|(info, feedback)| info.push_next(feedback))
            .collect();
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        let result = unsafe { device.create_compute_pipelines(state.handle, &instrumented, None) };
        if result.is_ok() {
            state.generation.fetch_add(
                cache_updates(&feedback, infos.iter().map(|info| info.flags)),
                Ordering::Relaxed,
            );
        }
        call.finish(result.is_ok());
        result
    }

    // Logical owns the physical device; stop/join before destroying it. This
    // also covers initialization failure after Logical has been constructed.
    pub(super) fn destroy(&self, device: &ash::Device) {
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

// A successful cache hit creates an executable, not new compiler data. Avoid
// serializing a multi-GiB blob again just for warmed PSO installation. Invalid
// feedback is deliberately conservative: unseen driver data still gets saved.
fn cache_updates(
    feedback: &[vk::PipelineCreationFeedback],
    flags: impl Iterator<Item = vk::PipelineCreateFlags>,
) -> u64 {
    let hit = vk::PipelineCreationFeedbackFlags::VALID
        | vk::PipelineCreationFeedbackFlags::APPLICATION_PIPELINE_CACHE_HIT;
    feedback
        .iter()
        .zip(flags)
        .filter(|(item, flags)| {
            !flags.contains(vk::PipelineCreateFlags::FAIL_ON_PIPELINE_COMPILE_REQUIRED)
                && !item.flags.contains(hit)
        })
        .count() as u64
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn read_blob(path: &Path, p: &vk::PhysicalDeviceProperties) -> std::io::Result<Vec<u8>> {
    let mut file = fs::File::open(path)?;
    let metadata = file.metadata()?;
    let invalid = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "incompatible or corrupt Vulkan cache file",
        )
    };
    // Reject oversized/truncated files before allocating or reading their body.
    // Keep the envelope separate: draining it from a multi-GiB Vec would move
    // every byte just before the driver consumes the same allocation.
    if !metadata.is_file()
        || metadata.len() < ENVELOPE_BYTES + 32
        || metadata.len() > MAX_BLOB + ENVELOPE_BYTES
    {
        return Err(invalid());
    }
    let mut envelope = [0u8; ENVELOPE_BYTES as usize];
    file.read_exact(&mut envelope)?;
    let length = u64::from_le_bytes(envelope[8..16].try_into().unwrap());
    let checksum = u64::from_le_bytes(envelope[16..24].try_into().unwrap());
    if &envelope[..8] != MAGIC
        || length < 32
        || length > MAX_BLOB
        || length != metadata.len() - ENVELOPE_BYTES
    {
        return Err(invalid());
    }
    let capacity = usize::try_from(length).map_err(|_| invalid())?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(capacity)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::OutOfMemory, error))?;
    Read::by_ref(&mut file)
        .take(length)
        .read_to_end(&mut bytes)?;
    let mut trailing = [0u8; 1];
    if bytes.len() != capacity || file.read(&mut trailing)? != 0 || checksum != fingerprint(&bytes)
    {
        return Err(invalid());
    }
    let word = |offset| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    if word(0) < 32
        || word(0) as usize > bytes.len()
        || word(4) != vk::PipelineCacheHeaderVersion::ONE.as_raw() as u32
        || word(8) != p.vendor_id
        || word(12) != p.device_id
        || bytes[16..32] != p.pipeline_cache_uuid
    {
        return Err(invalid());
    }
    Ok(bytes)
}

// Detect accidental corruption before opaque driver bytes reach Vulkan.
fn fingerprint(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    })
}
