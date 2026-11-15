//! Renderer startup and retained preparation, separate from live replay.
use super::*;
use std::path::Path;

impl Runtime {
    /// Called by the host during the real game run, never by a model check.
    pub fn open_renderer(&mut self, cache: &Path) -> Result<(), Error> {
        self.open_renderer_on(cache, &[], |_| 0)
    }

    pub fn open_renderer_on(
        &mut self,
        cache: &Path,
        extensions: &[&str],
        create_surface: impl Fn(u64) -> u64 + Send + 'static,
    ) -> Result<(), Error> {
        self.open_renderer_configured_on(cache, extensions, create_surface, || Ok(None), false)
    }

    /// Prepare actual retained native requests before guest replay.
    /// The host supplies its live window size/close state;
    /// preparation UI frames are explicitly not guest gameplay frames.
    pub fn open_renderer_preparing_on(
        &mut self,
        cache: &Path,
        extensions: &[&str],
        create_surface: impl Fn(u64) -> u64 + Send + 'static,
        window: impl FnMut() -> Result<Option<[u32; 2]>, Error> + Send + 'static,
    ) -> Result<(), Error> {
        self.open_renderer_configured_on(cache, extensions, create_surface, window, true)
    }

    fn open_renderer_configured_on(
        &mut self,
        cache: &Path,
        extensions: &[&str],
        create_surface: impl Fn(u64) -> u64 + Send + 'static,
        window: impl FnMut() -> Result<Option<[u32; 2]>, Error> + Send + 'static,
        native_startup: bool,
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
            cache,
            self.texture_owners.clone(),
            Box::new(window),
            native_startup,
        )?);
        Ok(())
    }
}

impl Executor {
    pub(super) fn open(
        mut gpu: vk::GameRenderer,
        cache: &Path,
        texture_owners: crate::texture_lifetime::Owners,
        window: preparation::Window,
        native_startup: bool,
    ) -> Result<Self, Error> {
        let preparation_started = std::time::Instant::now();
        let capture_only = std::env::var("ZELDA_SHADER_CAPTURE_MIGRATION").as_deref() == Ok("1");
        if capture_only {
            eprintln!(
                "nvn: CAPTURE-ONLY shader migration; recording current original Ampere provenance; NOT a readiness or performance check; remove ZELDA_SHADER_CAPTURE_MIGRATION after this capture"
            );
        } else {
            eprintln!(
                "nvn: pipeline preparation PREPARING; validating actual known compute/graphics requests; unseen requests remain live dependencies"
            );
        }
        let mut screen = preparation::Screen::new(window, capture_only)?;
        if std::env::var_os("ZELDA_NATIVE_PREP_STREAM").is_some() {
            screen.transport_progress(&mut gpu)?;
        } else {
            screen.show(&mut gpu, "KNOWN SHADER REQUESTS", 0, 0)?;
        }
        let native_fault_source = storage_fault::capture_source_from_env()?;
        let source_root = cache.join("native-source");
        let mut native_compiler = shader::native::Compiler::default();
        native_compiler.set_directory(&source_root);
        let mut native_compute_recipes = native_shader::recipes::Recipes::open(&source_root)?;
        native_compute_recipes
            .prepare_sampled_capacities(gpu.native_sampled_capacity_limit(false))?;
        let mut remote = if native_startup {
            let plan = world_preparation::Plan::inspect(
                &source_root,
                native_compute_recipes.pending(),
                gpu.native_capabilities(),
                native_fault_source,
                &mut native_compiler,
                |done, total| screen.show(&mut gpu, "COMPUTE ARTIFACT CHECK", done, total),
            )?;
            world_preparation::remote::Session::request(
                &source_root,
                gpu.native_capabilities(),
                native_fault_source,
                &plan,
            )?
        } else {
            None
        };
        if let Some(remote) = remote.as_mut() {
            remote.wait_inventory(|| screen.transport_progress(&mut gpu))?;
        }
        let caps = gpu.compute_caps();
        let mut executor = Self {
            texture_owners,
            audit: audit::Audit::from_env()?,
            gpu,
            native_compiler,
            native_cold_compiler: Default::default(),
            native_compute_recipes,
            native_fault_source,
            native_pipelines: Default::default(),
            native_products: Default::default(),
            native_scalar_bounds: Default::default(),
            native_draw_recipes: Default::default(),
            native_pipeline_counts: [0; 2],
            native_directories: Default::default(),
            native_image_plans: Default::default(),
            native_constants: Default::default(),
            native_texel_views: FastMap::default(),
            native_mesh_pairs: FastMap::default(),
            native_mesh_arguments: None,
            preparation_capture_only: capture_only,
            preparation: Some(screen),
            pools: Default::default(),
            readonly_storage: Default::default(),
            native_pointer_reads: Default::default(),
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
            textures: Default::default(),
            texture_cache: Default::default(),
            texture_coverage: FastMap::default(),
            texture_residents: Default::default(),
            bridge_scratch: Default::default(),
            graphics: graphics::State::default(),
            scene: Default::default(),
            images: images::Images::default(),
            window_origin_upper: false,
            depth_minus_w: true,
            queues: Default::default(),
            pending: FastMap::default(),
            copy_strides: [0; 2],
            counter_reports: Default::default(),
            submitted_counters: Vec::new(),
            release_events: Vec::new(),
            release_epoch: None,
            recording_mode: 0,
            reported_draw: false,
            reported_dispatch: false,
            recorded_publications: Default::default(),
            publications: Vec::new(),
            recorded_storage_faults: Vec::new(),
            storage_faults: Vec::new(),
            operation_textures: Default::default(),
            source_observation: Default::default(),
            source_epoch: 0,
            cpu_materialization_required: false,
            cpu_buffer_reads: Vec::new(),
            canonical_release_pending: false,
            recording_budget_yield: false,
            guest_operation_recorded: false,
            canonical_pause: None,
            deferred_textures: Default::default(),
            image_consumers: Default::default(),
            command_cursor: None,
            queued_input_scope: None,
            preparing_image_consumer: false,
            workload: workload::Workload::from_env()?,
        };
        executor.preparation_progress("NATIVE HELPERS", 0, 1)?;
        executor
            .gpu
            .prepare_builtin_pipelines()
            .map_err(Error::Renderer)?;
        executor.preparation_progress("NATIVE HELPERS", 1, 1)?;
        executor.prepare_known_native_compute(&source_root, remote)?;
        let count = executor.native_pipelines.len();
        if capture_only {
            eprintln!(
                "nvn: CAPTURE-ONLY migration active original_ampere={} elapsed_ms={}; recording live current inputs/recipes; NOT READY and not performance acceptance; original source admission and executed fault checks remain enabled",
                executor.native_pipelines.len(),
                preparation_started.elapsed().as_millis()
            );
            executor.preparation_progress("CAPTURE ACTIVE", count, count)?;
        } else {
            eprintln!(
                "nvn: pipeline preparation finished original_ampere={} elapsed_ms={}; source-independent native pipelines retained; live typed specializations and reported compiler gaps are not whole-game readiness",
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
