//! Hardware fence and timeline semaphore.

use ash::vk;

use crate::error::Error;

const WAIT_NS: u64 = 5_000_000_000;

pub(super) struct Timeline {
    pub(super) semaphore: vk::Semaphore,
    pub(super) acquire: vk::Semaphore,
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
        let acquire = match binary(device) {
            Ok(semaphore) => semaphore,
            Err(err) => {
                unsafe { device.destroy_semaphore(semaphore, None) };
                return Err(err);
            }
        };
        Ok(Self {
            semaphore,
            acquire,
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
        wait_acquire: bool,
        signal_ready: Option<vk::Semaphore>,
    ) -> Result<(), Error> {
        submit_fence(
            device,
            queue,
            commands,
            self,
            value,
            wait_acquire,
            signal_ready,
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
            device.destroy_semaphore(self.acquire, None);
            device.destroy_semaphore(self.semaphore, None);
        }
    }
}

fn binary(device: &ash::Device) -> Result<vk::Semaphore, Error> {
    unsafe { device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None) }.map_err(sync_err)
}

fn submit_fence(
    device: &ash::Device,
    queue: vk::Queue,
    commands: &[vk::CommandBuffer],
    timeline: &Timeline,
    value: u64,
    wait_acquire: bool,
    signal_ready: Option<vk::Semaphore>,
    fence: vk::Fence,
) -> Result<(), Error> {
    let commands: Vec<_> = commands
        .iter()
        .map(|&command| vk::CommandBufferSubmitInfo::default().command_buffer(command))
        .collect();
    let wait = vk::SemaphoreSubmitInfo::default()
        .semaphore(timeline.acquire)
        .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS);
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
    let waits = [wait];
    if !commands.is_empty() {
        info = info.command_buffer_infos(&commands);
    }
    if wait_acquire {
        info = info.wait_semaphore_infos(&waits);
    }
    unsafe { device.queue_submit2(queue, std::slice::from_ref(&info), fence) }.map_err(|result| {
        eprintln!("vk submit: {result:?}");
        Error::Submit
    })
}

fn sync_err(result: vk::Result) -> Error {
    eprintln!("vk semaphore: {result:?}");
    Error::Fence
}

fn fence_err(result: vk::Result) -> Error {
    eprintln!("vk fence: {result:?}");
    Error::Fence
}
