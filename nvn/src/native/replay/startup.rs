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
        let mut executor = Executor::open(
            gpu,
            cache,
            self.texture_owners.clone(),
            Box::new(window),
            native_startup,
        )?;
        match world_preparation::ProgramPreparationService::begin(
            &executor,
            cache.join("native-source"),
            self.compiler_cancellation(),
        ) {
            Ok((service, producer, predictions)) => {
                executor
                    .native_cold_compiler
                    .attach_predictions(predictions);
                executor.program_preparation = Some(service);
                self.program_preparation = Some(producer);
            }
            Err(error) => eprintln!(
                "nvn: program prediction unavailable: {error:?}; exact live preparation retained"
            ),
        }
        self.renderer = Some(Box::new(executor));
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
        let source_root = cache.join("native-source");
        let mut executor = Self::unprepared(gpu, cache, texture_owners, capture_only)?;
        let mut remote = if native_startup {
            let plan = world_preparation::Plan::inspect(
                &source_root,
                executor.native_compute_recipes.pending(),
                executor.gpu.native_capabilities(),
                executor.native_fault_source,
                &mut executor.native_compiler,
                |done, total| screen.show(&mut executor.gpu, "COMPUTE ARTIFACT CHECK", done, total),
            )?;
            world_preparation::remote::Session::request(
                &source_root,
                executor.gpu.native_capabilities(),
                executor.native_fault_source,
                &plan,
            )?
        } else {
            None
        };
        if let Some(remote) = remote.as_mut() {
            remote.wait_inventory(|| screen.transport_progress(&mut executor.gpu))?;
        }
        executor.preparation = Some(screen);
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
