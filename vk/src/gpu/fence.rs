//! Hardware fence and timeline semaphore.

use ash::vk;

use crate::error::Error;

const WAIT_NS: u64 = 5_000_000_000;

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
        commands: &[vk::CommandBuffer],
        value: u64,
        wait_acquire: Option<vk::Semaphore>,
        signal_ready: Option<vk::Semaphore>,
        sparse_wait: Option<(vk::Semaphore, u64)>,
    ) -> Result<(), Error> {
        submit_fence(
            device,
            queue,
            commands,
            self,
            value,
            wait_acquire,
            signal_ready,
            sparse_wait,
            vk::Fence::null(),
        )
    }

    pub(super) fn completed(&self, device: &ash::Device) -> Result<u64, Error> {
        unsafe { device.get_semaphore_counter_value(self.semaphore) }.map_err(fence_err)
    }

    pub(super) fn wait_value(&self, device: &ash::Device, value: u64) -> Result<(), Error> {
        let semaphores = [self.semaphore];
        let values = [value];
        let info = vk::SemaphoreWaitInfo::default()
            .semaphores(&semaphores)
            .values(&values);
        unsafe { device.wait_semaphores(&info, WAIT_NS) }.map_err(fence_err)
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
    commands: &[vk::CommandBuffer],
    timeline: &Timeline,
    value: u64,
    wait_acquire: Option<vk::Semaphore>,
    signal_ready: Option<vk::Semaphore>,
    sparse_wait: Option<(vk::Semaphore, u64)>,
    fence: vk::Fence,
) -> Result<(), Error> {
    let commands: Vec<_> = commands
        .iter()
        .map(|&command| vk::CommandBufferSubmitInfo::default().command_buffer(command))
        .collect();
    let mut waits: Vec<_> = wait_acquire
        .into_iter()
        .map(|semaphore| {
            vk::SemaphoreSubmitInfo::default()
                .semaphore(semaphore)
                .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        })
        .collect();
    if let Some((semaphore, value)) = sparse_wait {
        waits.push(
            vk::SemaphoreSubmitInfo::default()
                .semaphore(semaphore)
                .value(value)
                .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS),
        );
    }
    let mut signals = vec![
        vk::SemaphoreSubmitInfo::default()
            .semaphore(timeline.semaphore)
            .value(value)
            .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS),
    ];
    if let Some(ready) = signal_ready {
        signals.push(
            vk::SemaphoreSubmitInfo::default()
                .semaphore(ready)
                .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS),
        );
    }
    let mut info = vk::SubmitInfo2::default().signal_semaphore_infos(&signals);
    if !commands.is_empty() {
        info = info.command_buffer_infos(&commands);
    }
    info = info.wait_semaphore_infos(&waits);
    unsafe { device.queue_submit2(queue, std::slice::from_ref(&info), fence) }.map_err(|result| {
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
