//! Explicit host preparation UI, never a guest frame or a readiness substitute.
//! The existing image upload/present path owns its real GPU work and retirement.
use super::{Error, Executor};
use vk::graphics::{self as g, api as v};

mod font;
pub(super) mod jobs;
mod model;
mod render;
mod transport;
pub(super) use model::{HybridProgress, RemoteProgress, SourceProgress};

const WIDTH: u32 = 1200;
const HEIGHT: u32 = 760;
// Executor's guest resource allocator starts at one. Zero is reserved for this
// short-lived host image and is destroyed before interactive replay begins.
const IMAGE: u64 = 0;

pub(super) type Window = Box<dyn FnMut() -> Result<Option<[u32; 2]>, Error> + Send>;

pub(super) struct Screen {
    window: Window,
    created: bool,
    model: model::Model,
    last: Option<std::time::Instant>,
}

impl Screen {
    pub(super) fn set_graphics_jobs(&mut self, jobs: std::sync::Arc<jobs::Jobs>) {
        self.model.graphics = Some(jobs);
    }
    pub(super) fn set_driver_jobs(&mut self, jobs: vk::NativePreparationProgress) {
        self.model.driver_jobs = Some(jobs);
    }
    pub(super) fn new(window: Window, capture_only: bool) -> Result<Self, Error> {
        let mut model = model::Model::new(capture_only);
        model.cpu_limit = transport::configured_percent("ZELDA_NATIVE_PREP_CPU_LIMIT", 1)?;
        Ok(Self {
            window,
            created: false,
            model,
            last: None,
        })
    }

    pub(super) fn show(
        &mut self,
        gpu: &mut vk::GameRenderer,
        phase: &'static str,
        done: usize,
        total: usize,
    ) -> Result<(), Error> {
        self.model.startup = (phase, done, total);
        self.model.ready = matches!(phase, "READY" | "CAPTURE ACTIVE");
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
        // The SDL owner keeps processing input while a native compile blocks.
        // Check close/resize at every source or native-pipeline boundary.
        let Some([width, height]) = (self.window)()? else {
            return Ok(());
        };
        if width == 0 || height == 0 {
            return Ok(());
        }
        // One throttle for all concurrent producers, not one per changing label.
        if !self.model.ready
            && self
                .last
                .is_some_and(|last| last.elapsed() < std::time::Duration::from_millis(100))
        {
            return Ok(());
        }
        let first = !self.created;
        if first {
            gpu.create_texture(
                IMAGE,
                &g::TextureSpec {
                    format: v::Format::R8G8B8A8_UNORM,
                    extent: v::Extent3D {
                        width: WIDTH,
                        height: HEIGHT,
                        depth: 1,
                    },
                    levels: 1,
                    layers: 1,
                    kind: v::ImageType::TYPE_2D,
                    view_kind: v::ImageViewType::TYPE_2D,
                    usage: v::ImageUsageFlags::TRANSFER_SRC | v::ImageUsageFlags::TRANSFER_DST,
                    view_formats: &[],
                },
            )
            .map_err(Error::Renderer)?;
            self.created = true;
        }
        let pixels = render::pixels(&self.model);
        gpu.upload_texture(
            IMAGE,
            &[g::TextureUpload {
                level: 0,
                layer: 0,
                offset: v::Offset3D::default(),
                extent: v::Extent3D {
                    width: WIDTH,
                    height: HEIGHT,
                    depth: 1,
                },
                bytes: &pixels,
            }],
        )
        .map_err(Error::Renderer)?;
        // WSI can return NOT_READY until the compositor maps the first window.
        // Retry that initial acquire while retaining bounded window cancellation.
        let attempts = if first { 30 } else { 1 };
        for attempt in 0..attempts {
            let outcome = gpu
                .present_guest(
                    IMAGE,
                    v::Rect2D::default().extent(v::Extent2D {
                        width: WIDTH,
                        height: HEIGHT,
                    }),
                    v::Extent2D { width, height },
                )
                .map_err(Error::Renderer)?;
            match outcome {
                vk::PresentOutcome::Displayed(()) => break,
                vk::PresentOutcome::NotDisplayed(reason) => {
                    if attempt + 1 == attempts {
                        eprintln!(
                            "nvn: preparation UI not displayed={reason:?}; native work readiness is independent of window availability"
                        );
                    } else {
                        (self.window)()?;
                        std::thread::sleep(std::time::Duration::from_millis(8));
                    }
                }
            }
        }
        self.last = Some(std::time::Instant::now());
        Ok(())
    }

    pub(super) fn finish(self, gpu: &mut vk::GameRenderer) -> Result<(), Error> {
        if self.created {
            gpu.destroy_texture(IMAGE).map_err(Error::Renderer)?;
        }
        Ok(())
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
