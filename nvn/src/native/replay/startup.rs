//! Renderer startup and retained preparation, separate from live replay.
use super::*;
use std::path::Path;

impl Runtime {
    /// Called by the host during the real game run, never by a model check.
    pub fn open_renderer(&mut self, translator: &Path, cache: &Path) -> Result<(), Error> {
        self.open_renderer_on(translator, cache, &[], |_| 0)
    }

    pub fn open_renderer_on(
        &mut self,
        translator: &Path,
        cache: &Path,
        extensions: &[&str],
        create_surface: impl Fn(u64) -> u64 + Send + 'static,
    ) -> Result<(), Error> {
        self.open_renderer_configured_on(
            translator,
            cache,
            extensions,
            create_surface,
            || Ok(None),
            |_| Ok(()),
            false,
        )
    }

    /// Prepare real sources and retained native pipelines before guest replay.
    /// The host supplies its live window size/close state and archive discovery;
    /// preparation UI frames are explicitly not guest gameplay frames.
    pub fn open_renderer_preparing_on(
        &mut self,
        translator: &Path,
        cache: &Path,
        extensions: &[&str],
        create_surface: impl Fn(u64) -> u64 + Send + 'static,
        window: impl FnMut() -> Result<Option<[u32; 2]>, Error> + Send + 'static,
        prepare_sources: impl FnOnce(
            &mut dyn FnMut(usize, usize) -> Result<(), Error>,
        ) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.open_renderer_configured_on(
            translator,
            cache,
            extensions,
            create_surface,
            window,
            prepare_sources,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn open_renderer_configured_on(
        &mut self,
        translator: &Path,
        cache: &Path,
        extensions: &[&str],
        create_surface: impl Fn(u64) -> u64 + Send + 'static,
        window: impl FnMut() -> Result<Option<[u32; 2]>, Error> + Send + 'static,
        prepare_sources: impl FnOnce(
            &mut dyn FnMut(usize, usize) -> Result<(), Error>,
        ) -> Result<(), Error>,
        prepare_archives: bool,
    ) -> Result<(), Error> {
        if self.renderer.is_some() {
            return Err(Error::Argument);
        }
        self.frame_dump = crate::native::frame_dump::FrameDump::from_env()?;
        phase_profile::initialize();
        let gpu = vk::GameRenderer::open_with_surface_cache(
            extensions,
            create_surface,
            Some(&cache.join("vulkan-pipelines")),
        )
        .map_err(Error::Renderer)?;
        self.renderer = Some(Executor::open(
            gpu,
            translator,
            cache,
            self.texture_owners.clone(),
            Box::new(window),
            prepare_sources,
            prepare_archives,
        )?);
        Ok(())
    }
}

impl Executor {
    pub(super) fn open(
        mut gpu: vk::GameRenderer,
        translator: &Path,
        cache: &Path,
        texture_owners: crate::texture_lifetime::Owners,
        window: preparation::Window,
        prepare_sources: impl FnOnce(
            &mut dyn FnMut(usize, usize) -> Result<(), Error>,
        ) -> Result<(), Error>,
        prepare_archives: bool,
    ) -> Result<Self, Error> {
        let preparation_started = std::time::Instant::now();
        let capture_only = std::env::var("ZELDA_SHADER_CAPTURE_MIGRATION").as_deref() == Ok("1");
        if capture_only {
            eprintln!(
                "nvn: CAPTURE-ONLY shader migration; unresolved legacy inputs may run to capture current native provenance; NOT a readiness or performance check; remove ZELDA_SHADER_CAPTURE_MIGRATION after this capture"
            );
        } else {
            eprintln!(
                "nvn: pipeline preparation PREPARING; discovering archive programs and validating static eligibility, known dependencies and graphics recipes"
            );
        }
        let mut screen = preparation::Screen::new(window, capture_only)?;
        if std::env::var_os("ZELDA_NATIVE_PREP_STREAM").is_some() {
            screen.transport_progress(&mut gpu)?;
        } else {
            screen.show(&mut gpu, "SHADER ARCHIVES", 0, 0)?;
        }
        let native_fault_source = storage_fault::capture_source_from_env()?;
        let mut remote = world_preparation::remote::Session::request(
            &cache.join("native-source"),
            gpu.native_capabilities(),
            native_fault_source,
            prepare_archives,
        )?;
        if let Some(remote) = remote.as_mut() {
            remote.wait_inventory(|| screen.transport_progress(&mut gpu))?;
        } else {
            prepare_sources(&mut |done, total| {
                screen.show(&mut gpu, "SHADER ARCHIVES", done, total)
            })?;
        }
        let caps = gpu.compute_caps();
        eprintln!(
            "nvn: bounded physical storage loads {} (BDA + shaderInt64); subword/write/atomic operations use SSBOs",
            if gpu.buffer_device_address_supported() {
                "enabled"
            } else {
                "unavailable, using SSBOs"
            }
        );
        let mut shaders = shader::ShaderService::open(shader::ServicePaths {
            translator: translator.into(),
            cache_dir: cache.into(),
            identity: None,
        });
        shaders.set_host(shader::HostCaps {
            physical_storage: gpu.buffer_device_address_supported(),
            float64: caps.float64,
            storage_align: caps.storage_alignment,
            subgroup: shader::SubgroupSizes {
                vertex: caps.subgroup_size,
                fragment: caps.subgroup_size,
                // Native matrix lowering requires the translator's 32-lane
                // ABI. The backend pins compute to 32 when this is enabled;
                // only actual matrix shaders require full subgroups.
                compute: if caps.matrix_max_shared_memory != 0 {
                    32
                } else {
                    caps.subgroup_size
                },
            },
            gather_bits: caps.gather_bits,
        });
        // Configure before the first lookup: TKHM and the shared-memory limit
        // are part of ShaderService's translation/cache identity.
        shaders.set_matrix_host(caps.matrix_max_shared_memory);
        // Preparation is a startup boundary, not an opportunistic timeout.
        // Every known source and captured pipeline recipe must finish before
        // interactive replay. First-ever state combinations remain discoverable
        // only when the game actually supplies their render/texture answers.
        let pipeline_recipes = graphics::Recipes::open(cache)?;
        let prepared = if !prepare_archives {
            shaders
                .require_variants(&pipeline_recipes.required_variants())
                .map_err(Error::Shader)?;
            shaders
                .prepare_known_with_progress(|done, total| {
                    screen
                        .show(&mut gpu, "SHADER SOURCES", done, total)
                        .map_err(|error| {
                            shader::ServiceError::PreparationFailed(format!(
                                "preparation display: {error:?}"
                            ))
                        })
                })
                .map_err(Error::Shader)?
        } else {
            // Original sources are discovered once by the host. Native game
            // startup must not also lower/translate every source through the
            // portable service before compiling the very same guest program.
            Vec::new()
        };
        let mut native_compiler = shader::native::Compiler::default();
        native_compiler.set_directory(&cache.join("native-source"));
        let mut executor = Self {
            texture_owners,
            audit: audit::Audit::from_env()?,
            gpu,
            shaders,
            native_compiler,
            native_compute_recipes: native_shader::recipes::Recipes::open(
                &cache.join("native-source"),
            )?,
            native_fault_source,
            native_pipelines: Default::default(),
            native_products: Default::default(),
            native_scalar_bounds: Default::default(),
            native_draw_recipes: Default::default(),
            native_pipeline_counts: [0; 2],
            native_directories: Default::default(),
            native_image_plans: Default::default(),
            native_constants: Default::default(),
            native_texel_views: HashMap::new(),
            native_mesh_pairs: HashMap::new(),
            native_mesh_arguments: None,
            compute_sources: Default::default(),
            graphics_sources: Default::default(),
            installed: HashMap::new(),
            graphics_pipelines: HashMap::new(),
            preparation_capture_only: capture_only,
            pipeline_recipes,
            preparation: Some(screen),
            pools: Default::default(),
            readonly_storage: Default::default(),
            next_id: 0,
            program: None,
            producer_command: None,
            producer_compute_key: None,
            producer_native_sources: Vec::new(),
            producer_native_pipeline: None,
            visual_capture: None,
            ubos: [[Range::default(); 18]; 8],
            ssbos: [[Range::default(); 16]; 8],
            roots: [[[0; 64]; 8]; 8],
            storage_alignment: caps.storage_alignment,
            faulted: false,
            textures: HashMap::new(),
            texture_cache: Default::default(),
            texture_coverage: HashMap::new(),
            texture_residents: Default::default(),
            bridge_scratch: Default::default(),
            graphics: graphics::State::default(),
            viewport_size: [0.; 2],
            point_size: 1.,
            storage_addresses: vec![0; storage_fault::SUPPORT_BYTES],
            images: images::Images::default(),
            bindless: Default::default(),
            window_origin_upper: false,
            depth_minus_w: true,
            queues: HashMap::new(),
            pending: HashMap::new(),
            copy_strides: [0; 2],
            counter_reports: Default::default(),
            submitted_counters: None,
            release_events: Vec::new(),
            release_epoch: None,
            recording_mode: 0,
            reported_draw: false,
            reported_dispatch: false,
            recorded_buffer_writebacks: Vec::new(),
            image_writebacks: Vec::new(),
            recorded_image_writebacks: Vec::new(),
            buffer_writebacks: Vec::new(),
            recorded_storage_faults: Vec::new(),
            storage_faults: Vec::new(),
            operation_textures: Default::default(),
            source_observation: Default::default(),
            source_epoch: 0,
            cpu_materialization_required: false,
            cpu_buffer_reads: Vec::new(),
            canonical_release_pending: false,
            recording_budget_yield: false,
            image_consumers: Default::default(),
            command_cursor: None,
            preparing_image_consumer: false,
            workload: workload::Workload::from_env()?,
        };
        executor.preparation_progress("NATIVE HELPERS", 0, 1)?;
        executor
            .gpu
            .prepare_builtin_pipelines()
            .map_err(Error::Renderer)?;
        executor.preparation_progress("NATIVE HELPERS", 1, 1)?;
        let preparation = (|| {
            executor.prepare_compute(prepared)?;
            if prepare_archives {
                executor.prepare_archive_native(&cache.join("native-source"), remote)?;
            } else {
                executor.prepare_known_native_compute(&cache.join("native-source"))?;
                eprintln!(
                    "nvn: archive native preparation not requested by captured-only renderer entry; whole-world coverage not claimed"
                );
            }
            if !prepare_archives {
                executor.prepare_graphics_recipes()?;
            }
            Ok(())
        })();
        executor.shaders.finish_preparation();
        preparation?;
        let count = executor.installed.len()
            + executor.graphics_pipelines.len()
            + executor.native_pipelines.len();
        if capture_only {
            eprintln!(
                "nvn: CAPTURE-ONLY migration active compute={} graphics={} elapsed_ms={}; recording live current inputs/recipes; NOT READY and not performance acceptance; unresolved legacy dependencies remain preserved",
                executor.installed.len(),
                executor.graphics_pipelines.len(),
                preparation_started.elapsed().as_millis()
            );
            executor.preparation_progress("CAPTURE ACTIVE", count, count)?;
        } else {
            eprintln!(
                "nvn: pipeline preparation finished portable_compute={} portable_graphics={} original_ampere={} elapsed_ms={}; source-independent native pipelines retained; live typed specializations and reported compiler gaps are not whole-game readiness",
                executor.installed.len(),
                executor.graphics_pipelines.len(),
                executor.native_pipelines.len(),
                preparation_started.elapsed().as_millis()
            );
            executor.preparation_progress("READY", count, count)?;
        }
        if let Some(screen) = executor.preparation.take() {
            screen.finish(&mut executor.gpu)?;
        }
        Ok(executor)
    }
}
