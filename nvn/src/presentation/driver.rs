//! Host WSI gate. Shader verdict, image delivery and semaphore retirement are
//! separate events; none is inferred from the others.

use super::{
    PresentSample,
    observation::{Accepted, Observer, Publish},
};
use crate::{Error, Submission, context::Context};
use ash::vk;
use std::{
    sync::{
        Arc, Condvar, Mutex,
        mpsc::{self, Receiver, SyncSender},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Claimed,
    Complete {
        fenced: bool,
    },
}

#[derive(Default)]
pub(super) struct Flight {
    state: Mutex<State>,
    changed: Condvar,
}

impl Flight {
    pub fn claim(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        debug_assert!(matches!(*state, State::Idle));
        *state = State::Claimed;
    }

    fn complete(&self, fenced: bool) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        debug_assert!(matches!(*state, State::Claimed));
        *state = State::Complete { fenced };
        self.changed.notify_one();
    }

    pub fn fence(&self, timeout: u64) -> Option<bool> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let pending = |state: &mut State| matches!(*state, State::Claimed);
        let state = match timeout {
            0 => state,
            u64::MAX => self
                .changed
                .wait_while(state, pending)
                .unwrap_or_else(|e| e.into_inner()),
            ns => {
                self.changed
                    .wait_timeout_while(state, Duration::from_nanos(ns), pending)
                    .unwrap_or_else(|e| e.into_inner())
                    .0
            }
        };
        match *state {
            State::Idle => Some(false),
            State::Claimed => None,
            State::Complete { fenced } => Some(fenced),
        }
    }

    pub fn reset(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        debug_assert!(!matches!(*state, State::Claimed));
        *state = State::Idle;
    }
}

pub(super) struct Job {
    pub flight: Arc<Flight>,
    pub ready: vk::Semaphore,
    pub fence: vk::Fence,
    pub index: u32,
    pub id: u64,
    pub window: u64,
    pub source: u64,
    pub copy: u64,
    pub acquire_ns: u64,
    pub interval: u32,
    pub producer: Option<Submission>,
    pub observe: Publish,
}

struct Task {
    job: Job,
    claimed: bool,
}

impl Task {
    fn complete(&mut self, fenced: bool) {
        self.job.flight.complete(fenced);
        self.claimed = false;
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        if self.claimed {
            self.complete(false);
        }
    }
}

#[derive(Default, Clone)]
pub(super) enum Health {
    #[default]
    Available,
    OutOfDate,
    SurfaceLost,
    Failed(Arc<str>),
}

#[derive(Default)]
pub(super) struct Status(Mutex<Health>);

impl Status {
    pub fn get(&self) -> Health {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set(&self, next: Health) {
        let mut status = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(*status, Health::Failed(_))
            && !(matches!(*status, Health::SurfaceLost) && matches!(next, Health::OutOfDate))
        {
            if let Health::Failed(detail) = &next {
                eprintln!("nvn: WSI worker: {detail}");
            }
            *status = next;
        }
    }
}

pub(super) struct Driver {
    tx: Option<SyncSender<Task>>,
    thread: Option<JoinHandle<()>>,
    observer: Option<Observer>,
    status: Arc<Status>,
}

impl Driver {
    pub fn start(
        ctx: &Arc<Context>,
        swapchain: vk::SwapchainKHR,
        slots: usize,
        api: ash::khr::swapchain::Device,
    ) -> Result<Self, Error> {
        let (tx, rx) = mpsc::sync_channel(slots);
        let status = Arc::new(Status::default());
        let (observer, accepted) = Observer::start(ctx, swapchain, slots, status.clone())?;
        let driver = Worker {
            ctx: ctx.clone(),
            api,
            swapchain,
            status: status.clone(),
            accepted,
            verified: 0,
            pacing: None,
        };
        let thread = std::thread::Builder::new()
            .name("nvn-wsi".into())
            .spawn(move || driver.run(rx))
            .map_err(|e| Error::Loader(format!("start WSI worker: {e}")))?;
        Ok(Self {
            tx: Some(tx),
            thread: Some(thread),
            observer: Some(observer),
            status,
        })
    }

    pub fn health(&self) -> Health {
        self.status.get()
    }

    pub fn request(&self, command: Job) -> Result<(), Error> {
        command.flight.claim();
        let task = Task {
            job: command,
            claimed: true,
        };
        // Each live job owns a different slot, so this queue cannot fill.
        if self.tx.as_ref().is_none_or(|tx| tx.try_send(task).is_err()) {
            return Err(Error::Invalid("WSI worker lost its request channel"));
        }
        Ok(())
    }

    pub fn stop(&mut self) {
        self.tx = None;
        if self
            .thread
            .take()
            .is_some_and(|thread| thread.join().is_err())
        {
            // The worker completes any received slot before reporting failure.
            eprintln!("nvn: WSI worker panicked during swapchain retirement");
        }
        self.observer = None;
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Worker {
    ctx: Arc<Context>,
    api: ash::khr::swapchain::Device,
    swapchain: vk::SwapchainKHR,
    status: Arc<Status>,
    accepted: SyncSender<Accepted>,
    verified: u64,
    pacing: Option<Instant>,
}

impl Worker {
    fn run(mut self, rx: Receiver<Task>) {
        for task in rx {
            self.issue(task);
        }
    }

    fn issue(&mut self, mut task: Task) {
        let status = self.status.get();
        if !matches!(status, Health::Available) {
            return;
        }
        // Only a real shader verdict receipt parks this worker. Once it's
        // known good, the binary ready semaphore orders the outstanding blit
        // on the GPU, even when graphics and presentation are distinct queues.
        let verdict_start = Instant::now();
        let first_use = task
            .job
            .producer
            .as_ref()
            .filter(|p| p.value() > self.verified);
        if let Some(producer) = first_use {
            match producer.wait_timeout(u64::MAX) {
                Ok(true) => self.verified = producer.value(),
                Ok(false) => {
                    self.status
                        .set(Health::Failed("shader verdict wait timed out".into()));
                    return;
                }
                Err(error) => {
                    self.status.set(Health::Failed(
                        format!("shader verdict before present {}: {error}", task.job.id).into(),
                    ));
                    return;
                }
            }
        }
        let verdict_ns = if first_use.is_some() {
            nanos(verdict_start)
        } else {
            0
        };
        let job = &task.job;
        if job.interval > 1 {
            // VI exposes fixed 60 Hz ticks. FIFO provides single-refresh
            // pacing; multi-tick pacing belongs here, not to a guest core.
            let now = Instant::now();
            let period = Duration::from_nanos(u64::from(job.interval) * 1_000_000_000 / 60);
            let next = self.pacing.map_or(now, |last| (last + period).max(now));
            if next > now {
                std::thread::sleep(next - now);
            }
            self.pacing = Some(next);
        } else {
            self.pacing = None;
        }
        let handles = [self.swapchain];
        let fences = [job.fence];
        let ids = [job.id];
        let indices = [job.index];
        let waits = [job.ready];
        let mut fence = vk::SwapchainPresentFenceInfoEXT::default().fences(&fences);
        let mut id = vk::PresentIdKHR::default().present_ids(&ids);
        let info = vk::PresentInfoKHR::default()
            .swapchains(&handles)
            .wait_semaphores(&waits)
            .image_indices(&indices)
            .push_next(&mut fence)
            .push_next(&mut id);
        let start = Instant::now();
        let accepted = self.ctx.enqueue_window_present(&self.api, &info);
        let present_ns = nanos(start);
        match accepted {
            Ok(_) => {
                if self
                    .accepted
                    .try_send(Accepted {
                        sample: PresentSample {
                            id: job.id,
                            window: job.window,
                            source: job.source,
                            copy: job.copy,
                            acquire_ns: job.acquire_ns,
                            present_ns,
                            verdict_ns,
                        },
                        publish: job.observe,
                    })
                    .is_err()
                {
                    self.status.set(Health::Failed(
                        "accepted WSI present exceeded observer capacity".into(),
                    ));
                }
                task.complete(true);
            }
            // The queue wait is still enqueued; keep its real fence, but
            // never offer a rejected present ID to wait_for_present.
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                self.status.set(Health::OutOfDate);
                task.complete(true);
            }
            Err(vk::Result::ERROR_SURFACE_LOST_KHR) => {
                self.status.set(Health::SurfaceLost);
                task.complete(true);
            }
            Err(e) => {
                self.status
                    .set(Health::Failed(format!("vkQueuePresentKHR: {e:?}").into()));
            }
        }
    }
}

fn nanos(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX)
}
