//! Host redraws own WSI and never acquire the guest renderer mutex.
mod worker;
use super::*;
use crate::gpu::game::{
    CompletionWaiter, Submitted, frame_timing, graphics, graphics::texture::Texture, submission,
};
use std::collections::HashMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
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

impl Frame {
    fn fail(self, device: &ash::Device, error: Error) {
        let Self {
            texture,
            producer,
            submitted,
            reply,
            ..
        } = self;
        // No host presentation has consumed this image. Its accepted copy is
        // still a physical owner even when transport or an earlier frame fails.
        if producer.wait(submitted).is_ok() {
            texture.destroy(device);
        } else {
            // A failed physical verdict cannot free an in-flight allocation.
            // Retain the device owner just as failed renderer teardown does.
            std::mem::forget((texture, producer));
        }
        let _ = reply(Err(error));
    }
}

enum Request {
    Frame(Frame),
    Stop,
}

pub(in crate::gpu::game) struct HostPresenter {
    sender: mpsc::SyncSender<Request>,
    worker: Option<JoinHandle<()>>,
    stopping: Arc<AtomicBool>,
}

impl HostPresenter {
    fn start(renderer: GameRenderer) -> Result<Self, Error> {
        // Native guest admission holds at most this many credits, including
        // the frame currently processed by the host owner. The transport can
        // therefore accept every admitted copy without waiting for WSI while
        // the guest renderer and SDK issue owners are borrowed. Synchronous
        // legacy callers still own their ordinary reply wait.
        let (sender, receiver) = mpsc::sync_channel(MAX_PRESENTS_IN_FLIGHT);
        let stopping = Arc::new(AtomicBool::new(false));
        let worker_stopping = stopping.clone();
        let worker = std::thread::Builder::new()
            .name("host-presentation".into())
            .spawn(move || worker::run(renderer, receiver, &worker_stopping))
            .map_err(|error| {
                eprintln!("vk: cannot start host presentation owner: {error}");
                Error::Device
            })?;
        Ok(Self {
            sender,
            worker: Some(worker),
            stopping,
        })
    }
}

impl Drop for HostPresenter {
    fn drop(&mut self) {
        // Interrupt the WSI backoff even if Stop is behind admitted frames.
        self.stopping.store(true, Ordering::Release);
        if let Some(worker) = &self.worker {
            worker.thread().unpark();
        }
        let _ = self.sender.send(Request::Stop);
        if let Some(worker) = self.worker.take() {
            if worker.join().is_err() {
                eprintln!("vk: host presentation owner panicked");
            }
        }
    }
}

impl GameRenderer {
    // The peer borrows the device, never the guest command pool.
    fn presentation_renderer(&mut self) -> Result<Self, Error> {
        let device = &self.logical.device;
        let command_pool = unsafe {
            device.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(self.logical.family)
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                None,
            )
        }
        .map_err(|_| Error::Memory)?;
        let timeline = match crate::gpu::fence::Timeline::create(device) {
            Ok(timeline) => Arc::new(timeline),
            Err(error) => {
                unsafe { device.destroy_command_pool(command_pool, None) };
                return Err(error);
            }
        };
        let surface = self.lifetime.exchange_surface(vk::SurfaceKHR::null());
        let lifetime = Arc::new(submission::DeviceLifetime::presentation_peer(
            self.lifetime.clone(),
            timeline.clone(),
            surface,
        ));
        let surface_factory = std::mem::replace(&mut self.surface_factory, Box::new(|_| 0));
        self.surface = vk::SurfaceKHR::null();
        eprintln!(
            "vk: independent host presentation owner={} guest_owner={} separate_queue={}; retained real guest pixels, own command pool/timeline, host redraws do not complete guest work",
            lifetime.owner,
            self.lifetime.owner,
            self.logical.host_queue != self.queue,
        );
        Ok(Self {
            loaded: self.loaded.clone(),
            adapter: self.adapter.clone(),
            logical: self.logical.clone(),
            command_pool,
            queue: self.logical.host_queue,
            timeline,
            memory_budget: Default::default(),
            lifetime,
            buffers: HashMap::new(),
            cached_copy_sources: HashMap::new(),
            buffer_publications: HashMap::new(),
            programs: HashMap::new(),
            graphics: graphics::Graphics::default(),
            surface,
            surface_factory,
            surface_lost: false,
            next_surface_attempt: None,
            surface_loss_logs: 0,
            counters: Default::default(),
            counter_actions: Vec::new(),
            operation_profile: None,
            frame_timing: frame_timing::Timer::host_only(),
            preparation_workers: 1,
            submissions: Default::default(),
            dependencies: Default::default(),
            host_presenter: None,
            external_dependency: None,
        })
    }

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
        match self
            .host_presenter
            .as_ref()
            .ok_or(Error::Phase)?
            .sender
            .send(Request::Frame(frame))
        {
            Ok(()) => Ok(()),
            Err(mpsc::SendError(Request::Frame(frame))) => {
                frame.fail(&self.logical.device, Error::Device);
                Err(Error::Device)
            }
            Err(mpsc::SendError(Request::Stop)) => unreachable!("sent a frame"),
        }
    }
}
