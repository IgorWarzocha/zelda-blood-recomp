//! Hardware fence and timeline semaphore.

use ash::vk;

use crate::error::Error;

const WAIT_NS: u64 = 5_000_000_000;

/// One ordered completion point within a single host queue submission.
pub(super) struct Batch {
    pub commands: Vec<vk::CommandBuffer>,
    pub value: u64,
}

pub(super) struct Timeline {
    pub(super) semaphore: vk::Semaphore,
    pub(super) signaled: std::sync::atomic::AtomicU64,
}

impl Timeline {
    pub(super) fn create(device: &ash::Device) -> Result<Self, Error> {
        let mut kind = vk::SemaphoreTypeCreateInfo::default()
            .semaphore_type(vk::SemaphoreType::TIMELINE)
            .initial_value(0);
        let timeline_info = vk::SemaphoreCreateInfo::default().push_next(&mut kind);
        let semaphore =
            unsafe { device.create_semaphore(&timeline_info, None) }.map_err(sync_err)?;
        Ok(Self {
            semaphore,
            signaled: std::sync::atomic::AtomicU64::new(0),
        })
    }

    pub(super) fn value(&self, requested: u64) -> u64 {
        let old = self.signaled.load(std::sync::atomic::Ordering::Relaxed);
        let value = requested.max(old.saturating_add(1));
        self.signaled
            .store(value, std::sync::atomic::Ordering::Relaxed);
        value
    }

    /// Queue acceptance only. A timeline value is not completion evidence.
    pub(super) fn enqueue(
        &self,
        device: &ash::Device,
        queue: vk::Queue,
        batches: &[Batch],
        wait_acquire: Option<vk::Semaphore>,
        signal_ready: Option<vk::Semaphore>,
        sparse_wait: Option<(vk::Semaphore, u64)>,
        external_wait: Option<(vk::Semaphore, u64)>,
    ) -> Result<(), Error> {
        submit_fence(
            device,
            queue,
            batches,
            self,
            wait_acquire,
            signal_ready,
            sparse_wait,
            external_wait,
            vk::Fence::null(),
        )
    }

    pub(super) fn completed(&self, device: &ash::Device) -> Result<u64, Error> {
        unsafe { device.get_semaphore_counter_value(self.semaphore) }.map_err(fence_err)
    }

    pub(super) fn wait_value(&self, device: &ash::Device, value: u64) -> Result<(), Error> {
        self.wait_value_for(device, value, WAIT_NS)?
            .then_some(())
            .ok_or_else(|| fence_err(vk::Result::TIMEOUT))
    }

    pub(super) fn wait_value_for(
        &self,
        device: &ash::Device,
        value: u64,
        ns: u64,
    ) -> Result<bool, Error> {
        let semaphores = [self.semaphore];
        let values = [value];
        let info = vk::SemaphoreWaitInfo::default()
            .semaphores(&semaphores)
            .values(&values);
        match unsafe { device.wait_semaphores(&info, ns) } {
            Ok(()) => Ok(true),
            Err(vk::Result::TIMEOUT) => Ok(false),
            Err(e) => Err(fence_err(e)),
        }
    }

    pub(super) fn destroy(&self, device: &ash::Device) {
        unsafe {
            device.destroy_semaphore(self.semaphore, None);
        }
    }
}

fn submit_fence(
    device: &ash::Device,
    queue: vk::Queue,
    batches: &[Batch],
    timeline: &Timeline,
    wait_acquire: Option<vk::Semaphore>,
    signal_ready: Option<vk::Semaphore>,
    sparse_wait: Option<(vk::Semaphore, u64)>,
    external_wait: Option<(vk::Semaphore, u64)>,
    fence: vk::Fence,
) -> Result<(), Error> {
    let commands: Vec<Vec<_>> = batches
        .iter()
        .map(|batch| {
            batch
                .commands
                .iter()
                .map(|&command| vk::CommandBufferSubmitInfo::default().command_buffer(command))
                .collect()
        })
        .collect();
    let mut waits: Vec<_> = wait_acquire
        .into_iter()
        .map(|semaphore| {
            vk::SemaphoreSubmitInfo::default()
                .semaphore(semaphore)
                .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        })
        .collect();
    for (semaphore, value) in sparse_wait.into_iter().chain(external_wait) {
        waits.push(
            vk::SemaphoreSubmitInfo::default()
                .semaphore(semaphore)
                .value(value)
                .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS),
        );
    }
    let signals: Vec<Vec<_>> = batches
        .iter()
        .enumerate()
        .map(|(index, batch)| {
            let mut signals = vec![
                vk::SemaphoreSubmitInfo::default()
                    .semaphore(timeline.semaphore)
                    .value(batch.value)
                    .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS),
            ];
            if index + 1 == batches.len()
                && let Some(ready) = signal_ready
            {
                signals.push(
                    vk::SemaphoreSubmitInfo::default()
                        .semaphore(ready)
                        .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS),
                );
            }
            signals
        })
        .collect();
    // Separate SubmitInfo2 batches order signals of the same timeline. Each
    // signal covers its own body and earlier work, without waiting for later
    // bodies. The first batch's waits also cover all later submission stages.
    let infos: Vec<_> = commands
        .iter()
        .zip(&signals)
        .enumerate()
        .map(|(index, (commands, signals))| {
            let info = vk::SubmitInfo2::default()
                .command_buffer_infos(commands)
                .signal_semaphore_infos(signals);
            if index == 0 {
                info.wait_semaphore_infos(&waits)
            } else {
                info
            }
        })
        .collect();
    unsafe { device.queue_submit2(queue, &infos, fence) }.map_err(|result| {
        eprintln!("vk submit: {result:?}");
        super::buffer::accounting::report("queue-submit-error");
        if result == vk::Result::ERROR_DEVICE_LOST {
            Error::DeviceLost
        } else {
            Error::Submit
        }
    })
}

fn sync_err(result: vk::Result) -> Error {
    eprintln!("vk semaphore: {result:?}");
    Error::Fence
}

fn fence_err(result: vk::Result) -> Error {
    eprintln!("vk fence: {result:?}");
    if result == vk::Result::ERROR_DEVICE_LOST {
        Error::DeviceLost
    } else {
        Error::Fence
    }
}
