//! Known startup work is recovered from checked, already observed requests.
//! No archive walk, guessed bindings, guest payload, or old renderer.
use super::cold_startup;
use super::*;
use nvn::{BindingLayout, Device, abi as vk};
use platform::memory::{CompilationWait, DriverAdmission, DriverAdmissionRequest, DriverKind};
use shader::compute_requests;
use std::{
    collections::HashSet,
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

pub(super) const WORKERS: usize = 3;
pub(super) const RETAINED_GRAPHICS: usize = 256;

pub(super) fn hex(key: [u8; 32]) -> String {
    key.into_iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(in crate::graphics) fn artifact_layout(artifact: &n::Artifact) -> Arc<[BindingLayout]> {
    use vk::DescriptorType as T;
    let stages = graphics::stage_flags(artifact.stage);
    artifact
        .interface
        .images
        .iter()
        .map(|image| BindingLayout {
            binding: image.binding,
            count: image.count,
            stages,
            kind: match (image.shape, image.kind) {
                (n::ImageShape::Buffer, n::ImageKind::Sampled) => T::UNIFORM_TEXEL_BUFFER,
                (n::ImageShape::Buffer, n::ImageKind::Storage) => T::STORAGE_TEXEL_BUFFER,
                (_, n::ImageKind::Sampled) => T::SAMPLED_IMAGE,
                (_, n::ImageKind::Storage) => T::STORAGE_IMAGE,
            },
        })
        .chain(
            artifact
                .interface
                .samplers
                .iter()
                .map(|sampler| BindingLayout {
                    binding: sampler.binding,
                    count: sampler.count,
                    stages,
                    kind: T::SAMPLER,
                }),
        )
        .collect()
}

pub(in crate::graphics) fn device_stage<'a>(
    artifact: &'a n::Artifact,
    caps: &nvn::GpuCaps,
) -> nvn::graphics::DeviceShaderStage<'a> {
    let stage = graphics::stage_flags(artifact.stage);
    nvn::graphics::DeviceShaderStage {
        stage,
        spirv: &artifact.spirv,
        specialization: &[],
        subgroup32: caps.subgroup32_stages.contains(stage),
    }
}

impl Compilation {
    pub(super) fn install_startup(
        &mut self,
        source: [u8; 32],
        spec: n::Specialization,
        artifact: Arc<n::Artifact>,
    ) {
        let products = self.products.entry(source).or_default();
        products.retain(|product| product.artifact.strong_count() != 0);
        if !products
            .iter()
            .any(|product| product.specialization == spec)
        {
            products.push(Product {
                specialization: spec,
                artifact: Arc::downgrade(&artifact),
                from_startup: true,
            });
            if artifact.stage == n::Stage::Compute {
                self.startup_compute.push(artifact);
            } else {
                self.startup_graphics.push_back(artifact);
                if self.startup_graphics.len() > RETAINED_GRAPHICS {
                    self.startup_graphics.pop_front();
                }
            }
        }
    }
}

impl State {
    pub(in crate::graphics) fn prepare_startup(
        &mut self,
        device: &mut Device,
        root: &Path,
        mut progress: impl FnMut(&mut Device, &str, usize, usize) -> Result<(), BootFault>,
    ) -> Result<(), BootFault> {
        let started = Instant::now();
        self.set_directory(root);
        let files = compute_requests::inventory(root).map_err(fault)?;
        let mut jobs = Vec::new();
        let mut known = HashSet::new();
        let (mut errors, mut unsupported, mut missing, mut duplicates) = (0, 0, 0, 0);
        progress(device, "Known compute shaders", 0, 0)?;
        for path in &files {
            let request = match compute_requests::load(path) {
                Ok(request) => request,
                Err(error) => {
                    errors += 1;
                    eprintln!("native.startup compute request rejected: {error}");
                    continue;
                }
            };
            if request
                .spec
                .images
                .iter()
                .any(|image| image.shape == n::ImageShape::Buffer)
            {
                unsupported += 1;
                eprintln!(
                    "native.startup compute unsupported texel-buffer source={}",
                    hex(request.identity)
                );
                continue;
            }
            let origin = root
                .join("native-direct")
                .join(format!("{}.origin", hex(request.identity)));
            if !origin.try_exists().map_err(fault)? {
                missing += 1;
                eprintln!(
                    "native.startup compute missing original source={}",
                    hex(request.identity)
                );
                continue;
            }
            let read = || -> Result<_, BootFault> {
                let source = n::Source::load_native(root, &request.identity).map_err(fault)?;
                if source.info().map_err(fault)?.stage != n::Stage::Compute {
                    return Err(fault("non-compute source in retained compute request"));
                }
                let spec = capability_spec(n::Stage::Compute, request.spec, device.caps());
                let key = n::compilation_identity(&source, &spec).map_err(fault)?;
                Ok((source, spec, key))
            };
            match read() {
                Ok((source, spec, key)) if known.insert(key) => {
                    jobs.push((source, spec, key, path))
                }
                Ok(_) => duplicates += 1,
                Err(error) => {
                    errors += 1;
                    eprintln!("native.startup compute request rejected: {error}");
                }
            }
        }
        let total = jobs.len();
        let stopped = AtomicBool::new(false);
        let caps = ShaderCaps::from(device.caps());
        let (mut cached, mut built, mut pipelines) = (0, 0, 0);
        let mut waiting = Vec::new();
        progress(device, "Known compute shaders", 0, total)?;
        std::thread::scope(|scope| -> Result<(), BootFault> {
            let (out, results) = std::sync::mpsc::sync_channel(WORKERS);
            let _cancel = cold_startup::CancelOnDrop(&stopped);
            for worker in 0..WORKERS.min(total) {
                let out = out.clone();
                let mut compiler = self.compilation.compiler.fork_worker();
                let jobs = &jobs;
                let stopped = &stopped;
                scope.spawn(move || {
                    for nth in (worker..jobs.len()).step_by(WORKERS) {
                        if stopped.load(Ordering::Acquire) {
                            break;
                        }
                        let (source, spec, key, path) = &jobs[nth];
                        let result = cold_startup::product(
                            &mut compiler,
                            root,
                            cold_startup::Request::Compute(path),
                            caps,
                            source,
                            spec,
                            stopped,
                        );
                        if out.send((nth, *key, result)).is_err() {
                            break;
                        }
                    }
                });
            }
            drop(out);
            let mut done = 0;
            while done < total {
                match results.recv_timeout(std::time::Duration::from_millis(75)) {
                    Ok((nth, key, result)) => {
                        done += 1;
                        let (source, spec, _, _) = &jobs[nth];
                        match result.and_then(|(hit, artifact)| {
                            graphics::qualify(&artifact, device.caps())?;
                            self.compilation.install_startup(
                                source.identity(),
                                spec.clone(),
                                Arc::clone(&artifact),
                            );
                            cached += usize::from(hit);
                            built += usize::from(!hit);
                            if self.try_install_compute(device, &artifact)?.is_some() {
                                waiting.push((nth, hit, artifact));
                            } else {
                                pipelines += 1;
                                installed(source.identity(), key, &artifact, hit);
                            }
                            Ok(())
                        }) {
                            Ok(()) => {}
                            Err(error) => {
                                errors += 1;
                                eprintln!(
                                    "native.startup compute unavailable key={}: {error}",
                                    hex(key)
                                );
                            }
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        return Err(fault(
                            "native startup compute workers stopped before finishing",
                        ));
                    }
                }
                progress(device, "Known compute shaders", done, total)?;
            }
            Ok(())
        })?;
        let mut driver_deferred = 0;
        let pending = waiting.len();
        for (done, (nth, hit, artifact)) in waiting.into_iter().enumerate() {
            progress(device, "Known compute pipelines", done, pending)?;
            let (source, _, key, _) = &jobs[nth];
            match self.try_install_compute(device, &artifact) {
                Ok(None) => {
                    pipelines += 1;
                    installed(source.identity(), *key, &artifact, hit);
                }
                Ok(Some(wait)) => {
                    driver_deferred += 1;
                    eprintln!(
                        "native.startup compute driver deferred key={} words={}: {wait:?}",
                        hex(*key),
                        artifact.spirv.len()
                    );
                }
                Err(error) => {
                    errors += 1;
                    eprintln!(
                        "native.startup compute unavailable key={}: {error}",
                        hex(*key)
                    );
                }
            }
        }
        if pending != 0 {
            progress(device, "Known compute pipelines", pending, pending)?;
        }
        eprintln!(
            "native.startup compute observed={} selected={total} cache_hits={cached} compiled={built} installed={pipelines} driver_deferred={driver_deferred} unsupported={unsupported} missing={missing} duplicates={duplicates} failed={errors} elapsed_ms={} compiler={}",
            files.len(),
            started.elapsed().as_millis(),
            n::compiler_identity()
        );
        Ok(())
    }

    fn try_install_compute(
        &mut self,
        device: &Device,
        artifact: &n::Artifact,
    ) -> Result<Option<CompilationWait>, BootFault> {
        let mut request = DriverAdmissionRequest::for_pipeline(
            artifact.spirv.len(),
            DriverKind::Compute,
            1,
            true,
        );
        // Holding this ticket while waiting would prevent cold workers from
        // starting. The ready artifact survives until the post-worker retry.
        let mut permit = match request.poll(&AtomicBool::new(false)).map_err(fault)? {
            DriverAdmission::Granted(permit) => permit,
            DriverAdmission::Waiting(wait) => return Ok(Some(wait)),
        };
        let layout = artifact_layout(artifact);
        self.stable.compute_pipeline(
            device,
            artifact,
            &layout,
            device_stage(artifact, device.caps()),
            true,
        )?;
        permit.driver_completed();
        Ok(None)
    }
}

fn installed(source: [u8; 32], key: [u8; 32], artifact: &n::Artifact, hit: bool) {
    eprintln!(
        "native.startup compute installed source={} key={} artifact={} cache={}",
        hex(source),
        hex(key),
        hex(artifact.fingerprint),
        if hit { "hit" } else { "compiled" },
    );
}

pub(super) fn capability_spec(
    stage: n::Stage,
    spec: n::Specialization,
    caps: &nvn::GpuCaps,
) -> n::Specialization {
    ShaderCaps::from(caps).specialize(stage, spec)
}

#[derive(Clone, Copy)]
pub(super) struct ShaderCaps {
    pub subgroup32_stages: vk::ShaderStageFlags,
    pub subgroup_size: u32,
    pub preserved_float16: bool,
    pub denorm_flush_32: bool,
    pub dynamic_texture_offsets: bool,
}

impl From<&nvn::GpuCaps> for ShaderCaps {
    fn from(caps: &nvn::GpuCaps) -> Self {
        Self {
            subgroup32_stages: caps.subgroup32_stages,
            subgroup_size: caps.subgroup_size,
            preserved_float16: caps.preserved_float16,
            denorm_flush_32: caps.denorm_flush_32,
            dynamic_texture_offsets: caps.dynamic_texture_offsets,
        }
    }
}

impl ShaderCaps {
    pub(super) fn specialize(
        self,
        stage: n::Stage,
        mut spec: n::Specialization,
    ) -> n::Specialization {
        spec.preserved_float16 = self.preserved_float16;
        spec.denorm_flush_32 = self.denorm_flush_32;
        spec.dynamic_texture_offsets = self.dynamic_texture_offsets;
        spec.cooperative_matrix = false;
        spec.runtime_sampled_images = false;
        spec.fault_capture = false;
        spec.subgroup_size = if self
            .subgroup32_stages
            .contains(graphics::stage_flags(stage))
        {
            32
        } else {
            self.subgroup_size
        };
        spec
    }
}
