//! Host redraws own WSI and never acquire the guest renderer mutex.
mod renderer;
mod worker;
use super::*;
use crate::gpu::game::{CompletionWaiter, Submitted, graphics::texture::Texture};
use std::sync::{Mutex, mpsc};
use std::thread::JoinHandle;

type Before = fn() -> Result<(Option<PresentOverlay>, [u32; 2]), String>;

#[derive(Clone, Copy)]
struct Hooks {
    before: Before,
}

static HOOKS: Mutex<Option<Hooks>> = Mutex::new(None);

/// The callback observes host UI only, never guest present/completion.
pub fn install_host_overlay_hooks(before: Before) {
    *HOOKS.lock().unwrap_or_else(|p| p.into_inner()) = Some(Hooks { before });
}

type Outcome = Result<PresentOutcome<PresentTimings>, Error>;
type Reply = Box<dyn FnOnce(Outcome) -> Result<(), Error> + Send>;
type Validate = Box<dyn FnOnce() -> Result<(), Error> + Send>;

struct Frame {
    spacing: std::time::Duration,
    texture: Texture,
    crop: vk::Rect2D,
    extent: vk::Extent2D,
    overlay: Option<PresentOverlay>,
    producer: CompletionWaiter,
    submitted: Submitted,
    reply: Reply,
    validate: Option<Validate>,
}

enum Request {
    Frame(Frame),
    Stop,
}

pub(in crate::gpu::game) struct HostPresenter {
    sender: mpsc::SyncSender<Request>,
    worker: Option<JoinHandle<()>>,
}

impl HostPresenter {
    fn start(renderer: GameRenderer) -> Result<Self, Error> {
        let (sender, receiver) = mpsc::sync_channel(1);
        let worker = std::thread::Builder::new()
            .name("host-presentation".into())
            .spawn(move || worker::run(renderer, receiver))
            .map_err(|error| {
                eprintln!("vk: cannot start host presentation owner: {error}");
                Error::Device
            })?;
        Ok(Self {
            sender,
            worker: Some(worker),
        })
    }
}

impl Drop for HostPresenter {
    fn drop(&mut self) {
        let _ = self.sender.send(Request::Stop);
        if let Some(worker) = self.worker.take() {
            if worker.join().is_err() {
                eprintln!("vk: host presentation owner panicked");
            }
        }
    }
}

impl GameRenderer {
    pub(in crate::gpu::game::present) fn present_on_host(
        &mut self,
        id: u64,
        crop: vk::Rect2D,
        extent: vk::Extent2D,
        overlay: Option<&PresentOverlay>,
        frame_boundary: bool,
        owned_source: bool,
    ) -> Result<PresentOutcome<PresentTimings>, Error> {
        let (send, receive) = mpsc::sync_channel(1);
        self.handoff_on_host(
            id,
            crop,
            extent,
            overlay,
            frame_boundary,
            owned_source,
            std::time::Duration::ZERO,
            None,
            Box::new(move |outcome| send.send(outcome).map_err(|_| Error::Device)),
        )?;
        receive.recv().map_err(|_| Error::Device)?
    }

    pub(in crate::gpu::game) fn handoff_on_host(
        &mut self,
        id: u64,
        crop: vk::Rect2D,
        extent: vk::Extent2D,
        overlay: Option<&PresentOverlay>,
        frame_boundary: bool,
        owned_source: bool,
        spacing: std::time::Duration,
        validate: Option<Validate>,
        reply: Reply,
    ) -> Result<(), Error> {
        self.lifetime.check_device_faults()?;
        if self.host_presenter.is_none() {
            let renderer = self.presentation_renderer()?;
            self.host_presenter = Some(HostPresenter::start(renderer)?);
        }
        if frame_boundary {
            self.end_frame_timestamp()?;
        } else {
            self.frame_timing.invalidate_interleaved_present();
        }
        let gpu_frame_ns = self.frame_timing.completed_ns();
        let retained = if owned_source {
            if self.has_texture_views(id) {
                return Err(Error::Phase);
            }
            id
        } else {
            let copy = self.graphics.vacant_texture_id().ok_or(Error::Memory)?;
            self.copy_present_source(id, copy)?;
            copy
        };
        self.flush_recorded("host-present-handoff")?;
        let image = self.graphics.images.get(&retained).ok_or(Error::Missing)?;
        // Follow this image's actual producer, not a later unrelated submission.
        let submitted = self
            .image_handoff_submission(image.handle)
            .ok_or(Error::Phase)?;
        let texture = self
            .graphics
            .images
            .remove(&retained)
            .ok_or(Error::Missing)?;
        self.dependencies
            .forget(crate::gpu::game::dependencies::Resource::Image(
                texture.handle,
                texture.aspect,
            ));
        self.submissions.image_uses.remove(&texture.handle);
        platform::frame_trace::event(
            "present_handoff",
            format_args!("source={id} owned_source={owned_source} submitted={submitted:?}"),
        );
        let budget = overlay.and_then(|_| self.device_memory_budget());
        let reply: Reply = Box::new(move |result| {
            reply(result.map(|outcome| {
                outcome.map(|mut timings| {
                    timings.gpu_frame_ns = gpu_frame_ns;
                    timings.vram_usage_budget = budget;
                    timings
                })
            }))
        });
        let frame = Frame {
            spacing,
            texture,
            crop,
            extent,
            overlay: overlay.cloned(),
            producer: self.completion_waiter(),
            submitted,
            reply,
            validate,
        };
        self.host_presenter
            .as_ref()
            .ok_or(Error::Phase)?
            .sender
            .send(Request::Frame(frame))
            .map_err(|_| Error::Device)
    }
}
