//! Known startup work is recovered from checked, already observed requests.
//! No archive walk, guessed bindings, guest payload, or old renderer.
use super::cold_startup;
use super::startup_work::{drive_startup, startup_workers};
use super::*;
use nvn::{BindingLayout, Device, Pipeline, PipelineCompiler, abi as vk};
use platform::memory::{CompilationWait, DriverAdmission, DriverAdmissionRequest, DriverKind};
use shader::compute_requests;
use std::{
    collections::HashSet,
    sync::{Mutex, atomic::AtomicBool},
    time::Instant,
};

mod offline_target;

#[derive(Default)]
pub(super) struct ComputeProducts {
    artifacts: Vec<Arc<n::Artifact>>,
    pub(super) sources: n::KnownComputeSources,
}

pub(super) const RETAINED_GRAPHICS: usize = 256;

pub(super) fn hex(key: [u8; 32]) -> String {
    key.into_iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(in crate::graphics) fn stage_layout(
    stage: n::Stage,
    spec: &n::Specialization,
) -> nvn::DescriptorLayout {
    use vk::DescriptorType as T;
    let stages = graphics::stage_flags(stage);
    let directory = spec.runtime_image_directory();
    spec.images
        .iter()
        .map(|image| BindingLayout {
            runtime: image.runtime_array(directory),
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
        .chain(spec.samplers.iter().map(|sampler| BindingLayout {
            runtime: sampler.runtime_array(directory),
            binding: sampler.binding,
            count: n::SamplerNumeric::for_images(&spec.images).physical_count(sampler.count),
            stages,
            kind: T::SAMPLER,
        }))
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
        full_subgroups: artifact.interface.required_features.cooperative_matrix,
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
                artifact_use: None,
                link: None,
                from_startup: true,
            });
            if artifact.stage == n::Stage::Compute {
                self.startup_compute.artifacts.push(artifact);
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
        mut progress: impl FnMut(&mut Device, &'static str, usize, usize) -> Result<(), BootFault>,
    ) -> Result<(), BootFault> {
        let started = Instant::now();
        self.set_directory(root);
        if let Err(error) = offline_target::capture(root, device.caps()) {
            eprintln!("native.startup offline target unavailable: {error}");
        }
        let files = compute_requests::inventory(root).map_err(fault)?;
        let mut jobs = Vec::new();
        let mut known = HashSet::new();
        let mut sources = HashMap::<[u8; 32], Arc<n::Source>>::new();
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
            if !sources.contains_key(&request.identity) && !origin.try_exists().map_err(fault)? {
                missing += 1;
                eprintln!(
                    "native.startup compute missing original source={}",
                    hex(request.identity)
                );
                continue;
            }
            let mut read = || -> Result<_, BootFault> {
                let source = match sources.entry(request.identity) {
                    std::collections::hash_map::Entry::Occupied(known) => known.get().clone(),
                    std::collections::hash_map::Entry::Vacant(missing) => {
                        let source = n::Source::load_shared_native(root, &request.identity)
                            .map_err(fault)?;
                        missing.insert(source).clone()
                    }
                };
                if source.info().map_err(fault)?.stage != n::Stage::Compute {
                    return Err(fault("non-compute source in retained compute request"));
                }
                let spec = capability_spec(&source, request.spec, device.caps())?;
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
        let caps = ShaderCaps::from(device.caps());
        let driver = device.pipeline_compiler();
        let template = self.compilation.compiler.fork_worker();
        let workers = startup_workers(total);
        let claimed = Mutex::new(HashSet::new());
        let (mut cached, mut built, mut pipelines, mut shared) = (0, 0, 0, 0);
        let mut waiting = Vec::new();
        let mut qualified_sources = HashSet::new();
        let mut done = 0;
        progress(device, "Known compute shaders", 0, total)?;
        drive_startup(
            &jobs,
            || template.fork_worker(),
            |compiler, (source, spec, _, path), cancel| -> Result<_, BootFault> {
                let (hit, artifact) = cold_startup::product(
                    compiler,
                    root,
                    cold_startup::Request::Compute(path),
                    caps,
                    source,
                    spec,
                    cancel,
                )?;
                graphics::qualify(&artifact, driver.caps())?;
                let layout = stage_layout(artifact.stage, spec);
                let new = claimed
                    .lock()
                    .map_err(|_| fault("startup compute claims poisoned"))?
                    .insert((artifact.fingerprint, layout.clone()));
                let outcome = new
                    .then(|| install_compute(&driver, &artifact, &layout, workers, cancel, false));
                Ok((hit, artifact, layout, outcome))
            },
            |result| {
                if let Some((nth, result)) = result {
                    done += 1;
                    let (source, spec, key, _) = &jobs[nth];
                    match result {
                        Ok((hit, artifact, layout, outcome)) => {
                            if source.task().is_none() {
                                qualified_sources.insert(source.identity());
                            }
                            self.compilation.install_startup(
                                source.identity(),
                                spec.clone(),
                                Arc::clone(&artifact),
                            );
                            cached += usize::from(hit);
                            built += usize::from(!hit);
                            match outcome {
                                Some(Ok(Install::Created {
                                    pipeline,
                                    cache_only,
                                })) => {
                                    self.stable.publish_compute(
                                        artifact.fingerprint,
                                        layout,
                                        pipeline,
                                        true,
                                    );
                                    pipelines += 1;
                                    installed(source.identity(), *key, &artifact, hit, cache_only);
                                }
                                Some(Ok(Install::Waiting(_))) => {
                                    waiting.push((nth, hit, artifact, layout))
                                }
                                Some(Err(error)) => {
                                    errors += 1;
                                    eprintln!(
                                        "native.startup compute driver unavailable key={}: {error}",
                                        hex(*key)
                                    );
                                }
                                None => shared += 1,
                            }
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
                progress(device, "Known compute shaders", done, total)
            },
        )?;
        let mut driver_deferred = 0;
        let mut driver_cache_only = 0;
        let pending = waiting.len();
        if pending != 0 {
            let workers = startup_workers(pending);
            let mut done = 0;
            progress(device, "Known compute pipelines", done, pending)?;
            drive_startup(
                &waiting,
                || (),
                |(), (_, _, artifact, layout), cancel| {
                    install_compute(&driver, artifact, layout, workers, cancel, true)
                },
                |result| {
                    if let Some((index, result)) = result {
                        done += 1;
                        let (nth, hit, artifact, layout) = &waiting[index];
                        let (source, _, key, _) = &jobs[*nth];
                        match result {
                            Ok(Install::Created {
                                pipeline,
                                cache_only,
                            }) => {
                                self.stable.publish_compute(
                                    artifact.fingerprint,
                                    layout.clone(),
                                    pipeline,
                                    true,
                                );
                                pipelines += 1;
                                driver_cache_only += usize::from(cache_only);
                                installed(source.identity(), *key, artifact, *hit, cache_only);
                            }
                            Ok(Install::Waiting(wait)) => {
                                driver_deferred += 1;
                                eprintln!(
                                    "native.startup compute driver deferred key={} words={} cache_only=miss_or_unavailable: {wait:?}",
                                    hex(*key),
                                    artifact.spirv.len()
                                );
                            }
                            Err(error) => {
                                errors += 1;
                                eprintln!(
                                    "native.startup compute driver unavailable key={}: {error}",
                                    hex(*key)
                                );
                            }
                        }
                    }
                    progress(device, "Known compute pipelines", done, pending)
                },
            )?;
        }
        eprintln!(
            "native.startup compute observed={} selected={total} workers={workers} cache_hits={cached} compiled={built} installed={pipelines} shared_psos={shared} driver_cache_only={driver_cache_only} driver_deferred={driver_deferred} unsupported={unsupported} missing={missing} duplicates={duplicates} failed={errors} elapsed_ms={} compiler={}",
            files.len(),
            started.elapsed().as_millis(),
            n::compiler_identity()
        );
        self.compilation.startup_compute.sources.enqueue(
            jobs.into_iter()
                .map(|(source, _, _, _)| source)
                .filter(|source| qualified_sources.remove(&source.identity())),
        );
        Ok(())
    }
}

enum Install {
    Created {
        pipeline: Pipeline,
        cache_only: bool,
    },
    Waiting(CompilationWait),
}

fn install_compute(
    compiler: &PipelineCompiler,
    artifact: &n::Artifact,
    layout: &[BindingLayout],
    ceiling: usize,
    cancel: &AtomicBool,
    driver_only: bool,
) -> Result<Install, BootFault> {
    let mut request = DriverAdmissionRequest::for_pipeline(
        artifact.spirv.len(),
        DriverKind::Compute,
        ceiling,
        true,
    );
    let mut permit = loop {
        match request.poll(cancel).map_err(fault)? {
            DriverAdmission::Granted(permit) => break permit,
            DriverAdmission::Waiting(wait) => {
                // Do not starve compiler children by holding required priority
                // across the mixed phase. In the driver-only phase, wait for
                // admitted driver work, but not for unrelated desktop memory.
                if !driver_only {
                    return Ok(Install::Waiting(wait));
                }
                if wait.active == 0 && wait.pressure_bytes() != 0 {
                    // This branch must never enter heavy driver compilation.
                    // A real cache-only pipeline needs no cold-job reservation.
                    drop(request);
                    let pipeline = compiler
                        .try_cached_compute_artifact(
                            &device_stage(artifact, compiler.caps()),
                            layout,
                            &artifact.fingerprint,
                        )
                        .map_err(fault)?;
                    return Ok(match pipeline {
                        Some(pipeline) => Install::Created {
                            pipeline,
                            cache_only: true,
                        },
                        None => Install::Waiting(wait),
                    });
                }
                request.wait_for_change(cancel).map_err(fault)?;
            }
        }
    };
    let pipeline = compiler
        .compute_artifact(
            &device_stage(artifact, compiler.caps()),
            layout,
            &artifact.fingerprint,
        )
        .map_err(fault)?;
    permit.driver_completed();
    Ok(Install::Created {
        pipeline,
        cache_only: false,
    })
}

fn installed(source: [u8; 32], key: [u8; 32], artifact: &n::Artifact, hit: bool, cache_only: bool) {
    eprintln!(
        "native.startup compute installed source={} key={} artifact={} cache={} driver={}",
        hex(source),
        hex(key),
        hex(artifact.fingerprint),
        if hit { "hit" } else { "compiled" },
        if cache_only { "cache-only" } else { "admitted" },
    );
}

pub(super) fn capability_spec(
    source: &n::Source,
    spec: n::Specialization,
    caps: &nvn::GpuCaps,
) -> Result<n::Specialization, BootFault> {
    ShaderCaps::from(caps).specialize(source, spec)
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct ShaderCaps {
    pub sampled_limit: u32,
    pub subgroup32_stages: vk::ShaderStageFlags,
    pub subgroup_size: u32,
    pub preserved_float16: bool,
    pub denorm_flush_32: bool,
    pub dynamic_texture_offsets: bool,
    pub cooperative_matrix: bool,
    pub vulkan_memory_model: bool,
}

impl From<&nvn::GpuCaps> for ShaderCaps {
    fn from(caps: &nvn::GpuCaps) -> Self {
        Self {
            sampled_limit: if caps.runtime_arrays && caps.sampled_nonuniform {
                caps.limits
                    .max_per_stage_descriptor_sampled_images
                    .min(caps.limits.max_descriptor_set_sampled_images)
            } else {
                0
            },
            subgroup32_stages: caps.subgroup32_stages,
            subgroup_size: caps.subgroup_size,
            preserved_float16: caps.preserved_float16,
            denorm_flush_32: caps.denorm_flush_32,
            dynamic_texture_offsets: caps.dynamic_texture_offsets,
            cooperative_matrix: caps.cooperative_matrix,
            vulkan_memory_model: caps.vulkan_memory_model,
        }
    }
}

impl ShaderCaps {
    fn stage_width(self, stage: n::Stage) -> u32 {
        if self
            .subgroup32_stages
            .contains(graphics::stage_flags(stage))
        {
            32
        } else {
            self.subgroup_size
        }
    }

    fn matrix_wave32(self) -> bool {
        self.cooperative_matrix
            && self
                .subgroup32_stages
                .contains(vk::ShaderStageFlags::COMPUTE)
    }

    pub(super) fn specialize(
        self,
        source: &n::Source,
        spec: n::Specialization,
    ) -> Result<n::Specialization, BootFault> {
        n::NativeDeviceSpecialization {
            sampled_limit: self.sampled_limit,
            subgroup_size: self.stage_width(source.info().map_err(fault)?.stage),
            cooperative_matrix: self.matrix_wave32(),
            vulkan_memory_model: self.vulkan_memory_model,
            preserved_float16: self.preserved_float16,
            denorm_flush_32: self.denorm_flush_32,
            dynamic_texture_offsets: self.dynamic_texture_offsets,
        }
        .project(source, spec)
        .map_err(fault)
    }
}
