//! Offline preparation recovers checked, already observed compute requests.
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

mod archive_compute;
mod archive_libraries;
mod capabilities;

pub(in crate::graphics) fn archive_target(
    caps: &nvn::GpuCaps,
) -> shader_prep::CpuPreparationTarget {
    let caps = ShaderCaps::from(caps);
    let graphics_subgroups = [
        n::Stage::Vertex,
        n::Stage::TessControl,
        n::Stage::TessEval,
        n::Stage::Geometry,
        n::Stage::Fragment,
        n::Stage::Compute,
        n::Stage::Task,
        n::Stage::Mesh,
    ]
    .map(|stage| caps.stage_width(stage));
    shader_prep::CpuPreparationTarget {
        compute_subgroup_size: graphics_subgroups[n::Stage::Compute.native_index()],
        graphics_subgroups,
        device_subgroup_size: caps.subgroup_size,
        max_compute_workgroup_subgroups: caps.max_compute_workgroup_subgroups,
        dynamic_texture_offsets: caps.dynamic_texture_offsets,
        cooperative_matrix: caps.matrix_wave32(),
        vulkan_memory_model: caps.vulkan_memory_model,
        preserved_float16: caps.preserved_float16,
        shader_fma: caps.shader_fma,
        denorm_flush_32: caps.denorm_flush_32,
        canonical_vertex_inputs: caps.canonical_vertex_inputs,
        sampled_limit: caps.sampled_limit,
    }
}

mod offline_target {
    //! Snapshot the actual desktop execution target for the existing CPU producer.
    use super::*;

    pub(super) fn capture(root: &Path, caps: &nvn::GpuCaps) -> Result<(), BootFault> {
        std::fs::create_dir_all(root).map_err(fault)?;
        let root = root.canonicalize().map_err(fault)?;
        let root_text = root
            .to_str()
            .filter(|s| !s.chars().any(char::is_control))
            .ok_or_else(|| fault("invalid shader source root for offline preparation"))?;
        let caps = archive_target(caps);
        let subgroups = caps
            .graphics_subgroups
            .map(|size| size.to_string())
            .join(",");
        let sampled = caps.sampled_limit;
        n::verify_optimizer().map_err(fault)?;
        let request = format!(
            "version\t10\nscope\tarchive\ncompiler\t{}\nsource_root\t{root_text}\ntarget_route\tnative\ncompute_subgroup_size\t{}\ndevice_subgroup_size\t{}\nmax_compute_workgroup_subgroups\t{}\ndynamic_offsets\t{}\ncooperative_matrix\t{}\npreserved_float16\t{}\nshader_fma\t{}\ndenorm_flush_32\t{}\nvulkan_memory_model\t{}\nfault_source\t-\noptimize\t1\npolicy\tchunks\nchunk_size\t5000\ngraphics_subgroups\t{subgroups}\nsampled_capacity_limit\t{sampled}\n",
            n::compiler_identity(),
            caps.compute_subgroup_size,
            caps.device_subgroup_size,
            caps.max_compute_workgroup_subgroups,
            u8::from(caps.dynamic_texture_offsets),
            u8::from(caps.cooperative_matrix),
            u8::from(caps.preserved_float16),
            caps.shader_fma.bits(),
            u8::from(caps.denorm_flush_32),
            u8::from(caps.vulkan_memory_model),
        );
        let path = root.with_file_name("native-preparation-target.tsv");
        n::publish_preparation_record(&path, request.as_bytes()).map_err(fault)?;
        eprintln!("native.startup offline target={}", path.display());
        Ok(())
    }
}
pub(super) use capabilities::ShaderCaps;

#[derive(Default)]
pub(super) struct ComputeProducts {
    artifacts: Vec<Arc<n::Artifact>>,
    pub(super) sources: n::KnownComputeSources,
}

pub(super) const RETAINED_GRAPHICS: usize = 256;

pub(in crate::graphics) fn hex(key: [u8; 32]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = [0u8; 64];
    for (i, byte) in key.into_iter().enumerate() {
        out[i * 2] = DIGITS[usize::from(byte >> 4)];
        out[i * 2 + 1] = DIGITS[usize::from(byte & 0x0f)];
    }
    String::from_utf8(out.to_vec()).unwrap()
}

pub(in crate::graphics) fn stage_layout(
    stage: n::Stage,
    spec: &n::Specialization,
) -> Arc<[BindingLayout]> {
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
        .collect::<Vec<_>>()
        .into()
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
        subgroup32: ShaderCaps::from(caps).pins_subgroup32(stage, artifact.local_size),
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
    /// Bind current target facts without admitting any historical recipe.
    pub(in crate::graphics) fn initialize_live(
        &mut self,
        root: &Path,
        caps: &nvn::GpuCaps,
    ) -> Result<(), BootFault> {
        self.set_directory(root);
        if let Err(error) = offline_target::capture(root, caps) {
            eprintln!("native.startup offline target unavailable: {error}");
        }
        Ok(())
    }

    pub(in crate::graphics) fn bind_pipeline_work(
        &mut self,
        work: crate::graphics::pipeline_work::DriverWork,
    ) {
        self.stable.driver = work;
    }

    pub(in crate::graphics) fn prepare_startup(
        &mut self,
        device: &mut Device,
        root: &Path,
        selected: Option<&[std::path::PathBuf]>,
        mut progress: impl FnMut(&mut Device, &'static str, usize, usize) -> Result<(), BootFault>,
    ) -> Result<bool, BootFault> {
        let started = Instant::now();
        let inventory;
        let files = match selected {
            Some(files) => files,
            None => {
                inventory = compute_requests::inventory(root).map_err(fault)?;
                &inventory
            }
        };
        let mut jobs = Vec::new();
        let mut known = HashSet::new();
        let mut sources = HashMap::<[u8; 32], Arc<n::Source>>::new();
        let mut incompatible = 0;
        let mut need_singletons = HashMap::<[u8; 32], HashSet<u32>>::new();
        let (mut errors, mut unsupported, mut missing, mut duplicates) = (0, 0, 0, 0);
        progress(device, "Known compute shaders", 0, 0)?;
        for path in files {
            let request = match compute_requests::load(path) {
                Ok(request) => request,
                Err(error) => {
                    errors += 1;
                    eprintln!("native.startup compute request rejected: {error}");
                    continue;
                }
            };
            if selected.is_some()
                && path
                    .file_stem()
                    .and_then(|name| name.to_str())
                    .and_then(|key| u64::from_str_radix(key, 16).ok())
                    != Some(compute_requests::fingerprint(&request.payload))
            {
                errors += 1;
                eprintln!("native.startup compute request filename does not match its payload");
                continue;
            }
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
            // Storage-only programs have no runtime image directory. The
            // current ABI binds one image per slot, never an array by format.
            if request.legacy_storage_array {
                incompatible += 1;
                let sites = need_singletons.entry(request.identity).or_default();
                for image in &request.spec.images {
                    sites.extend(&image.instructions);
                }
                eprintln!(
                    "native.startup compute incompatible storage array source={} path={}",
                    hex(request.identity),
                    path.display()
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
            let read = || -> Result<_, BootFault> {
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
        let template = self.compilation.get_mut().unwrap().compiler.fork_worker();
        let workers = startup_workers(total);
        let claimed = Mutex::new(HashSet::new());
        let (mut cached, mut built, mut pipelines, mut shared) = (0, 0, 0, 0);
        let mut waiting = Vec::new();
        let mut qualified_sources = HashSet::new();
        let mut done = 0;
        let mut driver_cache_only = 0;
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
                            // A replacement must cover all observed storage
                            // instructions in one qualified specialization.
                            if let Some(sites) = need_singletons.get(&source.identity())
                                && !sites.is_empty()
                                && spec.images.iter().all(|image| {
                                    image.kind == n::ImageKind::Storage && image.count == 1
                                })
                                && sites.iter().all(|pc| {
                                    spec.images
                                        .iter()
                                        .any(|image| image.instructions.contains(pc))
                                })
                            {
                                need_singletons.remove(&source.identity());
                            }
                            if source.task().is_none() {
                                qualified_sources.insert(source.identity());
                            }
                            self.compilation.get_mut().unwrap().install_startup(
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
                                        BindingLayout::compute_schema(&layout, driver.caps()),
                                        pipeline,
                                        true,
                                    );
                                    pipelines += 1;
                                    driver_cache_only += usize::from(cache_only);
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
                                    BindingLayout::compute_schema(layout, driver.caps()),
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
        for identity in need_singletons.into_keys() {
            missing += 1;
            eprintln!(
                "native.startup compute missing singleton recipe source={}",
                hex(identity)
            );
        }
        eprintln!(
            "native.startup compute observed={} selected={total} workers={workers} cache_hits={cached} compiled={built} installed={pipelines} shared_psos={shared} driver_cache_only={driver_cache_only} driver_deferred={driver_deferred} unsupported={unsupported} incompatible={incompatible} missing={missing} duplicates={duplicates} failed={errors} elapsed_ms={} compiler={}",
            files.len(),
            started.elapsed().as_millis(),
            n::compiler_identity()
        );
        self.compilation
            .get_mut()
            .unwrap()
            .startup_compute
            .sources
            .enqueue(
                jobs.into_iter()
                    .map(|(source, _, _, _)| source)
                    .filter(|source| qualified_sources.remove(&source.identity())),
            );
        Ok(errors == 0
            && unsupported == 0
            && missing == 0
            && driver_deferred == 0
            && (selected.is_none() || incompatible == 0))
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
    if platform::replay_cache_only() {
        return compiler
            .try_cached_compute_artifact(
                &device_stage(artifact, compiler.caps()),
                layout,
                &artifact.fingerprint,
            )
            .map_err(fault)?
            .map(|pipeline| Install::Created {
                pipeline,
                cache_only: true,
            })
            .ok_or_else(|| fault(vk::Result::PIPELINE_COMPILE_REQUIRED));
    }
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
