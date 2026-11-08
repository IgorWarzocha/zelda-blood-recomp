//! Backend lifetime.
//!
//! Shutdown drains replay, then presents, then completion callbacks, then the
//! replay thread, memory, and the device. A stopped queue blocks that drain.

use crate::channel::Scheduler;
use crate::completion::Timeline;
use crate::error::Error;
use crate::event::SignalMode;
use crate::gpu::{Presented, Session};
use crate::ids::GuestTicket;
use crate::image::{DeviceCaps, ImageFlags, ImageKind, ImageStore};
use crate::record::{Executed, Recorder};
use crate::replay::{Replay, ReplayPhase, Submission};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackendPhase {
    Live,
    Stopped,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShutdownStep {
    ReplayDrain,
    Presents,
    Completion,
    ReplayThread,
    Memory,
    Device,
}

pub struct Backend {
    phase: BackendPhase,
    replay: Replay,
    timeline: Timeline,
    recorder: Recorder,
    scheduler: Scheduler,
    images: ImageStore,
    caps: DeviceCaps,
    gpu: Option<Session>,
    shutdown_log: Vec<ShutdownStep>,
}

impl Backend {
    pub fn new() -> Self {
        Self {
            phase: BackendPhase::Live,
            replay: Replay::new(),
            timeline: Timeline::new(),
            recorder: Recorder::new(),
            scheduler: Scheduler::new(),
            images: ImageStore::default(),
            caps: DeviceCaps::default(),
            gpu: None,
            shutdown_log: Vec::new(),
        }
    }

    /// Open a discrete RADV device. Integrated graphics are refused.
    pub fn open() -> Result<Self, Error> {
        let mut backend = Self::new();
        let session = Session::open()?;
        backend.caps.sampled_2d_view_of_3d = session.supports_view_2d();
        backend.gpu = Some(session);
        Ok(backend)
    }

    pub fn set_sampled_2d_view_of_3d(&mut self, enabled: bool) {
        self.caps.sampled_2d_view_of_3d = enabled;
    }

    pub fn create_image(
        &mut self,
        kind: ImageKind,
        depth: u32,
        levels: u32,
        layers: u32,
        prior: ImageFlags,
    ) -> Result<u64, Error> {
        self.ensure_live()?;
        let id = self
            .images
            .create(kind, depth, levels, layers, prior, &self.caps);
        let image = self.images.get(id).copied().ok_or(Error::Missing)?;
        if let Some(gpu) = self.gpu.as_mut() {
            if let Err(err) = gpu.allocate_guest(&image) {
                self.images.pop();
                return Err(err);
            }
        }
        Ok(id)
    }

    pub fn render_frame(&mut self) -> Result<Presented, Error> {
        self.ensure_live()?;
        let gpu = self.gpu.as_mut().ok_or(Error::Device)?;
        gpu.frame(0)
    }

    pub fn device_name(&self) -> Option<&str> {
        self.gpu.as_ref().map(Session::name)
    }

    pub fn gpu_step(&self) -> &'static str {
        self.gpu.as_ref().map(Session::step).unwrap_or("device")
    }

    pub fn image_flags(&self, id: u64) -> Option<ImageFlags> {
        self.images.get(id).map(|image| image.flags)
    }

    pub fn submit(&mut self, submission: Submission) -> Result<GuestTicket, Error> {
        self.ensure_live()?;
        Ok(GuestTicket::new(self.replay.enqueue_submit(submission)?))
    }

    pub fn present(&mut self, queue: u64) -> Result<GuestTicket, Error> {
        self.ensure_live()?;
        Ok(GuestTicket::new(self.replay.enqueue_present(queue)?))
    }

    pub fn release(&mut self, id: u64) -> Result<(), Error> {
        self.ensure_live()?;
        self.replay.enqueue_release(id)
    }

    pub fn write_back(&mut self, addr: u64) -> Result<(), Error> {
        self.ensure_live()?;
        self.replay.enqueue_write_back(addr)
    }

    pub fn loose_labels(&self) -> Vec<u64> {
        self.replay.loose_labels()
    }

    pub fn signal_cpu(&mut self, event: u64, mode: SignalMode, value: u32) {
        self.replay.signal_cpu(event, mode, value);
    }

    pub fn pump(&mut self) -> Result<u32, Error> {
        self.ensure_live()?;
        self.scheduler.pump();
        let Backend {
            replay,
            timeline,
            recorder,
            scheduler,
            images,
            caps,
            gpu,
            ..
        } = self;
        replay.pump(timeline, recorder, scheduler, images, caps, gpu.as_mut())
    }

    pub fn complete_to(&mut self, fence: u64) {
        let effects = self.timeline.reach(fence);
        for effect in &effects {
            self.replay.apply_effect(effect);
        }
    }

    pub fn fence_wait(&self, ticket: GuestTicket) -> bool {
        self.replay
            .ticket_reached(ticket.value(), self.timeline.done())
    }

    pub fn fence_done(&self) -> GuestTicket {
        GuestTicket::new(self.replay.frontier(self.timeline.done()))
    }

    pub fn physical_of(&self, ticket: GuestTicket) -> Option<u64> {
        self.replay.physical(ticket.value())
    }

    pub fn queue_phase(&self, queue: u64) -> ReplayPhase {
        self.replay
            .phase_of(queue, self.timeline.done(), &self.scheduler)
    }

    pub fn replayed_submits(&self) -> u64 {
        self.replay.replayed_submits()
    }

    pub fn contiguous_done(&self) -> u64 {
        self.replay.contiguous()
    }

    pub fn resume_captures(&self) -> u64 {
        self.replay.resume_captures
    }

    pub fn releases_done(&self) -> u64 {
        self.replay.releases_done
    }

    pub fn stalled(&self) -> bool {
        self.replay.stalled
    }

    pub fn event_value(&self, id: u64) -> u32 {
        self.replay.event_value(id)
    }

    pub fn recorded(&self) -> &[Executed] {
        self.recorder.executed()
    }

    pub fn gpu_scheduler(&mut self) -> &mut Scheduler {
        &mut self.scheduler
    }

    pub fn shutdown(&mut self) -> Result<(), Error> {
        if self.phase == BackendPhase::Stopped {
            return Ok(());
        }
        if self.replay.live != 0 {
            return Err(Error::Blocked);
        }
        self.shutdown_log.push(ShutdownStep::ReplayDrain);
        self.shutdown_log.push(ShutdownStep::Presents);
        let effects = self.timeline.finish();
        for effect in &effects {
            self.replay.apply_effect(effect);
        }
        self.shutdown_log.extend([
            ShutdownStep::Completion,
            ShutdownStep::ReplayThread,
            ShutdownStep::Memory,
            ShutdownStep::Device,
        ]);
        self.gpu.take();
        self.phase = BackendPhase::Stopped;
        Ok(())
    }

    pub fn shutdown_log(&self) -> &[ShutdownStep] {
        &self.shutdown_log
    }

    fn ensure_live(&self) -> Result<(), Error> {
        if self.phase == BackendPhase::Live {
            Ok(())
        } else {
            Err(Error::ShutDown)
        }
    }
}

impl Default for Backend {
    fn default() -> Self {
        Self::new()
    }
}
