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
        self.renderer = Some(Box::new(Executor::open(
            gpu,
            cache,
            self.shared.texture_owners.clone(),
            Box::new(window),
            native_startup,
        )?));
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
                executor.programs.compute.pending(),
                executor.gpu.native_capabilities(),
                executor.programs.fault_source,
                &mut executor.programs.compiler,
                |done, total| screen.show(&mut executor.gpu, "COMPUTE ARTIFACT CHECK", done, total),
            )?;
            world_preparation::remote::Session::request(
                &source_root,
                executor.gpu.native_capabilities(),
                executor.programs.fault_source,
                &plan,
            )?
        } else {
            None
        };
        if let Some(remote) = remote.as_mut() {
            remote.wait_inventory(|| screen.transport_progress(&mut executor.gpu))?;
        }
        executor.preparation = Some(screen);
        executor.preparation_progress("NATIVE HELPERS", 0, 2)?;
        executor
            .gpu
            .prepare_builtin_pipelines()
            .map_err(Error::Renderer)?;
        executor.prepare_mesh_argument_helper()?;
        executor.prepare_known_native_compute(&source_root, remote)?;
        let count = executor.programs.pipelines.len();
        if capture_only {
            eprintln!(
                "nvn: CAPTURE-ONLY migration active original_ampere={} elapsed_ms={}; recording live current inputs/recipes; NOT READY and not performance acceptance; original source admission and executed fault checks remain enabled",
                executor.programs.pipelines.len(),
                preparation_started.elapsed().as_millis()
            );
            executor.preparation_progress("CAPTURE ACTIVE", count, count)?;
        } else {
            eprintln!(
                "nvn: pipeline preparation finished original_ampere={} elapsed_ms={}; source-independent native pipelines retained; live typed specializations and reported compiler gaps are not whole-game readiness",
                executor.programs.pipelines.len(),
                preparation_started.elapsed().as_millis()
            );
            executor.preparation_progress("READY", count, count)?;
        }
        if let Some(screen) = executor.preparation.take() {
            screen.finish(&mut executor.gpu)?;
        }
        Ok(executor)
    }

    fn prepare_mesh_argument_helper(&mut self) -> Result<(), Error> {
        let program = self.id()?;
        let mut failure = None;
        let screen = &mut self.preparation;
        let result = self
            .gpu
            .prepare_native_mesh_arguments(program, |gpu, ready, total| {
                if let Some(screen) = screen.as_mut() {
                    if let Err(error) = screen.show(gpu, "NATIVE HELPERS", 1 + ready, 1 + total) {
                        failure = Some(error);
                        return false;
                    }
                }
                true
            });
        if let Some(error) = failure {
            return Err(error);
        }
        result.map_err(Error::Renderer)?;
        // The Vulkan owner installed the actual object and joined its worker.
        // Every successful Executor::open reaches this boundary before replay.
        self.native_mesh_arguments = Some(program);
        eprintln!(
            "nvn: native mesh argument helper READY program={program}; startup owner-installed, worker joined, no guest conversion or execution"
        );
        Ok(())
    }
}
