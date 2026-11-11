//! Driver compilation data, not pipeline recipes: this speeds later creation,
//! but cannot make unseen graphics state ready before its first use.
mod progress;
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    thread::JoinHandle,
    time::Duration,
};

use super::{adapter::Adapter, instance::Loaded};
use ash::vk;

const MAX_BLOB: u64 = 256 * 1024 * 1024;
const MAGIC: &[u8; 8] = b"ZVKPC001";

struct State {
    handle: vk::PipelineCache,
    generation: u64,
}

pub(super) struct PipelineCache {
    state: Arc<Mutex<State>>,
    progress: progress::Progress,
    worker: Mutex<Option<(mpsc::Sender<()>, JoinHandle<()>)>>,
}

/// One compiler worker owns this cache exclusively. Its seed is a snapshot of
/// the persistent cache; only the final merge takes the shared host lock.
pub(super) struct CompilerCache<'a> {
    cache: PipelineCache,
    target: &'a PipelineCache,
    device: &'a ash::Device,
}

impl std::ops::Deref for CompilerCache<'_> {
    type Target = PipelineCache;
    fn deref(&self) -> &PipelineCache {
        &self.cache
    }
}

impl Drop for CompilerCache<'_> {
    fn drop(&mut self) {
        let source = self.cache.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut target = self.target.state.lock().unwrap_or_else(|e| e.into_inner());
        if source.generation != 0 && target.handle != vk::PipelineCache::null() {
            match unsafe {
                self.device
                    .merge_pipeline_caches(target.handle, &[source.handle])
            } {
                Ok(()) => target.generation += source.generation,
                Err(error) => eprintln!(
                    "vk.pipeline_cache compiler merge failed={error:?}; compiled pipelines remain valid, driver data not persisted"
                ),
            }
        }
        // No creation/snapshot can still access the worker's cache at this
        // point. Queue execution retains pipelines, not their compiler cache.
        unsafe { self.device.destroy_pipeline_cache(source.handle, None) };
    }
}

impl PipelineCache {
    pub(super) fn compiler_seed(&self, device: &ash::Device) -> Result<Vec<u8>, crate::Error> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.handle == vk::PipelineCache::null() {
            return Ok(Vec::new());
        }
        unsafe { device.get_pipeline_cache_data(state.handle) }.map_err(|error| {
            eprintln!("vk.pipeline_cache compiler seed failed={error:?}");
            crate::Error::Pipeline
        })
    }

    pub(super) fn compiler<'a>(
        &'a self,
        device: &'a ash::Device,
        seed: &[u8],
    ) -> Result<CompilerCache<'a>, crate::Error> {
        let handle = unsafe {
            device.create_pipeline_cache(
                &vk::PipelineCacheCreateInfo::default().initial_data(seed),
                None,
            )
        }
        .map_err(|error| {
            eprintln!("vk.pipeline_cache compiler cache create failed={error:?}");
            crate::Error::Pipeline
        })?;
        Ok(CompilerCache {
            cache: PipelineCache {
                state: Arc::new(Mutex::new(State {
                    handle,
                    generation: 0,
                })),
                worker: Mutex::new(None),
                progress: self.progress.clone(),
            },
            target: self,
            device,
        })
    }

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
        let state = Arc::new(Mutex::new(State {
            handle,
            generation: 0,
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
                    let mut saved = 0;
                    loop {
                        let stopping = !matches!(
                            rx.recv_timeout(Duration::from_secs(10)),
                            Err(mpsc::RecvTimeoutError::Timeout)
                        );
                        progress.report();
                        // Driver access shares the same host lock as both creation
                        // paths. Disk I/O is deliberately outside that lock.
                        let snapshot = path.as_ref().and_then(|_| {
                            // Long native calls own this lock. Skip this snapshot,
                            // not the independent compile heartbeat, while busy.
                            let state = match state.try_lock() {
                                Ok(state) => state,
                                Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
                                Err(std::sync::TryLockError::WouldBlock) => return None,
                            };
                            if state.generation == saved {
                                None
                            } else {
                                match unsafe { device.get_pipeline_cache_data(state.handle) } {
                                    Ok(bytes) => Some((state.generation, bytes)),
                                    Err(error) => {
                                        eprintln!("vk.pipeline_cache snapshot failed={error:?}");
                                        None
                                    }
                                }
                            }
                        });
                        if let (Some(path), Some((generation, bytes))) = (path.as_ref(), snapshot) {
                            match persist(path, &bytes) {
                                Ok(()) => {
                                    saved = generation;
                                    eprintln!(
                                        "vk.pipeline_cache saved_bytes={} creations={generation}",
                                        bytes.len()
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
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let result = unsafe { device.create_graphics_pipelines(state.handle, infos, None) };
        state.generation += infos.len() as u64;
        call.finish(result.is_ok());
        result
    }

    pub(super) fn create_compute(
        &self,
        device: &ash::Device,
        infos: &[vk::ComputePipelineCreateInfo<'_>],
    ) -> Result<Vec<vk::Pipeline>, (Vec<vk::Pipeline>, vk::Result)> {
        let call = self.progress.begin("compute", infos.len());
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let result = unsafe { device.create_compute_pipelines(state.handle, infos, None) };
        state.generation += infos.len() as u64;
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
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        unsafe { device.destroy_pipeline_cache(state.handle, None) };
        state.handle = vk::PipelineCache::null();
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn read_blob(path: &Path, p: &vk::PhysicalDeviceProperties) -> std::io::Result<Vec<u8>> {
    let file = fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(MAX_BLOB + 25).read_to_end(&mut bytes)?;
    let invalid = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "incompatible or corrupt Vulkan cache file",
        )
    };
    if bytes.len() < 24 + 32 || bytes.len() as u64 > MAX_BLOB + 24 {
        return Err(invalid());
    }
    let length = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
    let checksum = u64::from_le_bytes(bytes[16..24].try_into().unwrap());
    if &bytes[..8] != MAGIC
        || length != (bytes.len() - 24) as u64
        || checksum != fingerprint(&bytes[24..])
    {
        return Err(invalid());
    }
    bytes.drain(..24);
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

fn persist(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if bytes.len() as u64 > MAX_BLOB {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "pipeline cache exceeds 256 MiB limit",
        ));
    }
    fs::create_dir_all(path.parent().unwrap())?;
    static NEXT_SAVE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let serial = NEXT_SAVE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let temporary: PathBuf = path.with_extension(format!("{}-{serial}.tmp", std::process::id()));
    let result = (|| {
        let mut file = fs::File::create(&temporary)?;
        file.write_all(MAGIC)?;
        file.write_all(&(bytes.len() as u64).to_le_bytes())?;
        file.write_all(&fingerprint(bytes).to_le_bytes())?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

// Detect accidental corruption before opaque driver bytes reach Vulkan.
fn fingerprint(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    })
}
