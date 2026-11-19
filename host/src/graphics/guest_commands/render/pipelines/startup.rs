//! Read address-free recipes from the normal profile and publish exact PSOs.
pub(super) mod record;

use super::*;
use crate::graphics::guest_commands::State;
use platform::memory::{CompilationWait, DriverAdmission, DriverAdmissionRequest, DriverKind};
use std::{
    collections::{HashSet, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::Instant,
};

const RESIDENT_PSOS: usize = 128;
const RETAINED_STAGES: usize = 64;

impl State {
    pub(crate) fn prepare_graphics_startup(
        &mut self,
        shaders: &mut guest_shaders::State,
        device: &mut Device,
        root: &Path,
        mut progress: impl FnMut(&mut Device, usize, usize) -> Result<(), BootFault>,
    ) -> Result<(), BootFault> {
        self.render.pipelines.root = Some(root.to_path_buf());
        let mut paths = Vec::new();
        // Install native observations first; their exact PSO state is known to
        // this producer. Older records remain usable compatibility candidates.
        for (order, directory) in ["nvn-device-graphics", "native-graphics-pipelines"]
            .into_iter()
            .enumerate()
        {
            let entries = match fs::read_dir(root.join(directory)) {
                Ok(entries) => entries,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(fault(e)),
            };
            for entry in entries {
                let entry = entry.map_err(fault)?;
                let path = entry.path();
                if path.extension().is_some_and(|e| e == "pipeline") {
                    paths.push((
                        order,
                        entry.metadata().and_then(|m| m.modified()).ok(),
                        path,
                    ));
                }
            }
        }
        paths.sort_unstable();
        let started = Instant::now();
        let total = paths.len();
        if total == 0 {
            return Ok(());
        }
        progress(device, 0, total)?;
        let mut installed = 0;
        let mut driver_only = 0;
        let mut incompatible = 0;
        let mut missing = 0;
        let mut existing = 0;
        let mut errors = 0;
        let mut stages = StageCache::default();
        let mut seen = HashSet::new();
        let mut parked = Vec::new();
        let stopped = AtomicBool::new(false);
        for (i, (_, _, path)) in paths.into_iter().enumerate() {
            let result = (|| {
                let Some(record) =
                    record::Record::read(&path, device.caps()).map_err(InstallError::State)?
                else {
                    return Ok(Outcome::Incompatible);
                };
                let artifacts = match stages.get(shaders, device, root, &record.requests)? {
                    Stages::Ready(artifacts) => artifacts,
                    Stages::Missing => return Ok(Outcome::Missing),
                    Stages::Incompatible => return Ok(Outcome::Incompatible),
                };
                let refs = artifacts.each_ref().map(Option::as_deref);
                let descriptors = refs
                    .into_iter()
                    .flatten()
                    .flat_map(|a| guest_shaders::artifact_layout(a).to_vec())
                    .collect::<Arc<_>>();
                let key = Key::new(
                    refs,
                    descriptors,
                    Arc::new(Fetch::new(&record.bindings, &record.attributes)),
                    record.colors.clone(),
                    record.fixed.clone(),
                );
                let cache = &mut self.render.pipelines.installed;
                if !seen.insert(key.clone()) || cache.contains_key(&key) {
                    return Ok(Outcome::Existing);
                }
                let words = refs.iter().flatten().map(|a| a.spirv.len()).sum();
                let request =
                    DriverAdmissionRequest::for_pipeline(words, DriverKind::Graphics, 1, true);
                let mut job = Job {
                    path,
                    key,
                    record,
                    request,
                };
                match job.try_install(device, refs, &stopped)? {
                    Install::Created(pipeline) => {
                        if installed < RESIDENT_PSOS {
                            cache.insert(job.key, pipeline);
                            Ok(Outcome::Installed)
                        } else {
                            Ok(Outcome::DriverOnly)
                        }
                    }
                    Install::Pressure(_) => {
                        parked.push(job);
                        Ok(Outcome::Parked)
                    }
                }
            })();
            let pump = matches!(&result, Ok(Outcome::Parked)) || (i + 1) % 8 == 0;
            match result {
                Ok(Outcome::Installed) => installed += 1,
                Ok(Outcome::DriverOnly) => driver_only += 1,
                Ok(Outcome::Existing) => existing += 1,
                Ok(Outcome::Missing) => missing += 1,
                Ok(Outcome::Incompatible) => incompatible += 1,
                Ok(Outcome::Parked) => {}
                Err(e) => count_error(e, &mut errors)?,
            }
            if pump {
                progress(device, i + 1, total)?;
            }
        }
        let mut pressure = 0;
        let retried = parked.len();
        for mut job in parked {
            progress(device, total, total)?;
            let result = (|| {
                let refs = match stages.get(shaders, device, root, &job.record.requests)? {
                    Stages::Ready(artifacts) => artifacts,
                    Stages::Missing => return Ok(Outcome::Missing),
                    Stages::Incompatible => return Ok(Outcome::Incompatible),
                };
                let refs = refs.each_ref().map(Option::as_deref);
                if refs.map(|s| s.map(|a| a.fingerprint)) != job.key.stages {
                    return Err(InstallError::State(fault(
                        "parked graphics stage fingerprint changed",
                    )));
                }
                job.request.set_required(true);
                match job.try_install(device, refs, &stopped)? {
                    Install::Created(pipeline) => {
                        if installed < RESIDENT_PSOS {
                            self.render.pipelines.installed.insert(job.key, pipeline);
                            Ok(Outcome::Installed)
                        } else {
                            Ok(Outcome::DriverOnly)
                        }
                    }
                    Install::Pressure(wait) => {
                        eprintln!(
                            "nvn: graphics PSO pressure-deferred record={} available_bytes={} required_bytes={}; ordinary live dependency retained",
                            job.path.file_name().unwrap_or_default().to_string_lossy(),
                            wait.available_bytes,
                            wait.required_bytes(),
                        );
                        Ok(Outcome::Parked)
                    }
                }
            })();
            match result {
                Ok(Outcome::Installed) => installed += 1,
                Ok(Outcome::DriverOnly) => driver_only += 1,
                Ok(Outcome::Missing) => missing += 1,
                Ok(Outcome::Incompatible) => incompatible += 1,
                Ok(Outcome::Parked) => pressure += 1,
                Ok(Outcome::Existing) => unreachable!("parked work is already unique"),
                Err(e) => count_error(e, &mut errors)?,
            }
        }
        progress(device, total, total)?;
        eprintln!(
            "nvn: graphics startup inventory={total} resident={installed} driver_prepared={driver_only} duplicate={existing} incompatible={incompatible} missing_current_stage={missing} errors={errors} pressure_retried={retried} pressure_deferred={pressure} ms={}; exact observed executable keys, no guessed state",
            started.elapsed().as_millis(),
        );
        Ok(())
    }
}

enum Outcome {
    Installed,
    DriverOnly,
    Existing,
    Missing,
    Incompatible,
    Parked,
}

struct Job {
    path: PathBuf,
    key: Key,
    record: record::Record,
    request: DriverAdmissionRequest,
}

enum Install {
    Created(Installed),
    Pressure(CompilationWait),
}

impl Job {
    fn try_install(
        &mut self,
        device: &Device,
        artifacts: [Option<&n::Artifact>; 2],
        stopped: &AtomicBool,
    ) -> Result<Install, InstallError> {
        let mut permit = match self
            .request
            .poll(stopped)
            .map_err(|e| InstallError::Startup(fault(e)))?
        {
            DriverAdmission::Granted(permit) => permit,
            DriverAdmission::Waiting(wait) => {
                // A wide job must not hold priority over the compiler children
                // preparing other real recipes. The parked job owns the request
                // and compact recipe, not unbounded SPIR-V or driver memory.
                self.request.set_required(false);
                return Ok(Install::Pressure(wait));
            }
        };
        let pipeline = self.key.install(
            device,
            Executable {
                artifacts,
                bindings: &self.record.bindings,
                attributes: &self.record.attributes,
                graphics: &self.record.graphics,
            },
            true,
        )?;
        permit.driver_completed();
        Ok(Install::Created(pipeline))
    }
}

#[derive(Default)]
struct StageCache {
    items: HashMap<[u8; 32], Option<Arc<n::Artifact>>>,
    order: VecDeque<[u8; 32]>,
}

enum Stages {
    Ready([Option<Arc<n::Artifact>>; 2]),
    Missing,
    Incompatible,
}

impl StageCache {
    fn get(
        &mut self,
        shaders: &mut guest_shaders::State,
        device: &Device,
        root: &Path,
        requests: &[[u8; 32]],
    ) -> Result<Stages, InstallError> {
        let mut artifacts = [None, None];
        for &request in requests {
            let artifact = match self.items.entry(request) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => {
                    let stage = shaders
                        .prepare_graphics_stage(root, request, device.caps())
                        .map_err(InstallError::State)?;
                    self.order.push_back(request);
                    e.insert(stage)
                }
            }
            .clone();
            if self.order.len() > RETAINED_STAGES {
                self.items.remove(&self.order.pop_front().unwrap());
            }
            let Some(artifact) = artifact else {
                return Ok(Stages::Missing);
            };
            let slot = match artifact.stage {
                n::Stage::Vertex => 0,
                n::Stage::Fragment => 1,
                _ => return Ok(Stages::Incompatible),
            };
            if artifact.interface.writes_shading_rate || artifacts[slot].is_some() {
                return Ok(Stages::Incompatible);
            }
            artifacts[slot] = Some(artifact);
        }
        Ok(if artifacts[0].is_some() {
            Stages::Ready(artifacts)
        } else {
            Stages::Incompatible
        })
    }
}

fn count_error(e: InstallError, errors: &mut usize) -> Result<(), BootFault> {
    match e {
        InstallError::Startup(e) => Err(e),
        e @ InstallError::Device(nvn::Error::Vulkan(vk::Result::ERROR_DEVICE_LOST)) => {
            Err(e.boot())
        }
        e => {
            *errors += 1;
            if *errors == 1 {
                eprintln!("nvn: retained graphics recipe declined: {e:?}");
            }
            Ok(())
        }
    }
}
