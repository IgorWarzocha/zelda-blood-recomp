//! Window-system observation is not the GPU semaphore retirement fence. A
//! blocked refresh cannot delay admission of the next fault-checked present.

use super::{PresentSample, driver::Status};
use crate::{Error, context::Context};
use ash::vk;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::JoinHandle,
};

pub(super) type Publish = fn(PresentSample) -> Result<(), String>;

pub(super) struct Accepted {
    pub sample: PresentSample,
    pub publish: Publish,
}

pub(super) struct Observer {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Observer {
    pub fn start(
        ctx: &Arc<Context>,
        swapchain: vk::SwapchainKHR,
        slots: usize,
        status: Arc<Status>,
    ) -> Result<(Self, SyncSender<Accepted>), Error> {
        let (tx, rx) = mpsc::sync_channel(slots + 1);
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let ctx = ctx.clone();
        let thread = std::thread::Builder::new()
            .name("nvn-wsi-observe".into())
            .spawn(move || observe(ctx, swapchain, rx, &status, &stopping))
            .map_err(|e| Error::Loader(format!("start WSI observer: {e}")))?;
        Ok((
            Self {
                stop,
                thread: Some(thread),
            },
            tx,
        ))
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // The WSI producer drops its sender before joining this observer.
        if self
            .thread
            .take()
            .is_some_and(|thread| thread.join().is_err())
        {
            eprintln!("nvn: WSI observer panicked during swapchain retirement");
        }
    }
}

fn observe(
    ctx: Arc<Context>,
    swapchain: vk::SwapchainKHR,
    rx: Receiver<Accepted>,
    status: &Status,
    stopping: &AtomicBool,
) {
    use super::driver::Health;
    let api = ash::khr::present_wait::Device::new(&ctx.instance, &ctx.vk);
    let mut unobserved = 0u64;
    while let Ok(job) = rx.recv() {
        loop {
            let stopping = stopping.load(Ordering::Acquire);
            let budget = if stopping { 0 } else { 20_000_000 };
            match unsafe { api.wait_for_present(swapchain, job.sample.id, budget) } {
                Ok(()) => {
                    if let Err(detail) = (job.publish)(job.sample) {
                        status.set(Health::Failed(detail.into()));
                        return;
                    }
                    break;
                }
                Err(vk::Result::TIMEOUT) if !stopping => continue,
                Err(vk::Result::TIMEOUT) => {
                    unobserved += 1;
                    break;
                }
                Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                    status.set(Health::OutOfDate);
                    unobserved += 1;
                    break;
                }
                Err(vk::Result::ERROR_SURFACE_LOST_KHR) => {
                    status.set(Health::SurfaceLost);
                    unobserved += 1;
                    break;
                }
                Err(result) => {
                    status.set(Health::Failed(
                        format!("vkWaitForPresentKHR: {result:?}").into(),
                    ));
                    return;
                }
            }
        }
    }
    if unobserved != 0 {
        eprintln!("nvn: swapchain retired with {unobserved} unobserved present id(s)");
    }
}
