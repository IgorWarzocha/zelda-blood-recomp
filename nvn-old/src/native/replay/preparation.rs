//! Explicit host preparation UI, never a guest frame or a readiness substitute.
//! The existing image upload/present path owns its real GPU work and retirement.
use super::{Error, Executor};

pub(super) mod jobs;
mod model;
mod render;
mod transport;
pub(super) use model::{HybridProgress, RemoteProgress, SourceProgress};

use player::preparation::{HEIGHT, WIDTH};

pub type Window = Box<dyn FnMut() -> Result<Option<[u32; 2]>, Error> + Send>;

pub struct Screen {
    window: Window,
    surface: vk::PreparationSurface,
    model: model::Model,
}

impl Screen {
    pub(super) fn set_graphics_jobs(&mut self, jobs: std::sync::Arc<jobs::Jobs>) {
        self.model.graphics = Some(jobs);
    }
    pub(super) fn set_driver_jobs(&mut self, jobs: vk::NativePreparationProgress) {
        self.model.driver_jobs = Some(jobs);
    }
    pub fn new(window: Window, capture_only: bool) -> Result<Self, Error> {
        let mut model = model::Model::new(capture_only);
        model.cpu_limit = transport::configured_percent("ZELDA_NATIVE_PREP_CPU_LIMIT", 1)?;
        Ok(Self {
            window,
            surface: Default::default(),
            model,
        })
    }

    pub fn show(
        &mut self,
        gpu: &mut vk::GameRenderer,
        phase: &'static str,
        done: usize,
        total: usize,
    ) -> Result<(), Error> {
        self.model.startup_progress(phase, done, total);
        self.draw(gpu)
    }

    pub(super) fn source_progress(
        &mut self,
        gpu: &mut vk::GameRenderer,
        progress: SourceProgress,
    ) -> Result<(), Error> {
        self.model.source_progress(progress);
        self.draw(gpu)
    }

    pub(super) fn driver_progress(
        &mut self,
        gpu: &mut vk::GameRenderer,
        ready: usize,
        accepted: usize,
        receiving_sources: bool,
        backpressured: bool,
    ) -> Result<(), Error> {
        self.model
            .driver_progress(ready, accepted, receiving_sources, backpressured);
        self.draw(gpu)
    }

    fn draw(&mut self, gpu: &mut vk::GameRenderer) -> Result<(), Error> {
        if let Some(cause) = self.model.graphics.as_ref().and_then(|jobs| jobs.failure()) {
            return Err(Error::Unsupported(cause));
        }
        let compute = self
            .model
            .hybrid
            .as_ref()
            .map(|h| &h.local)
            .or(self.model.sources.as_ref());
        if let Some(cause) = compute
            .and_then(|s| s.jobs.as_ref())
            .and_then(|jobs| jobs.failure())
        {
            return Err(Error::Unsupported(cause));
        }
        self.surface.show(
            gpu,
            [WIDTH, HEIGHT],
            self.model.ready,
            &mut self.window,
            || render::pixels(&self.model),
            Error::Renderer,
        )
    }

    pub fn finish(self, gpu: &mut vk::GameRenderer) -> Result<(), Error> {
        self.surface.finish(gpu).map_err(Error::Renderer)
    }
}

impl Executor {
    pub(super) fn hybrid_preparation_progress(
        &mut self,
        progress: HybridProgress,
    ) -> Result<(), Error> {
        if let Some(screen) = self.preparation.as_mut() {
            screen.model.hybrid_progress(progress);
            screen.transport_progress(&mut self.gpu)?;
        }
        Ok(())
    }

    pub(super) fn source_preparation_progress(
        &mut self,
        progress: SourceProgress,
    ) -> Result<(), Error> {
        if let Some(screen) = self.preparation.as_mut() {
            screen.source_progress(&mut self.gpu, progress)?;
        }
        Ok(())
    }

    pub(super) fn preparation_progress(
        &mut self,
        phase: &'static str,
        done: usize,
        total: usize,
    ) -> Result<(), Error> {
        if let Some(screen) = self.preparation.as_mut() {
            screen.show(&mut self.gpu, phase, done, total)?;
        }
        Ok(())
    }
}
