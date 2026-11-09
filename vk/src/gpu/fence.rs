//! Hardware fence and timeline semaphore.

use ash::vk;

use crate::error::Error;

const WAIT_NS: u64 = 5_000_000_000;

pub(super) struct Timeline {
    pub(super) semaphore: vk::Semaphore,
    pub(super) acquire: vk::Semaphore,
    pub(super) ready: vk::Semaphore,
    pub(super) signaled: u64,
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
        let ready = match binary(device) {
            Ok(semaphore) => semaphore,
            Err(err) => {
                unsafe {
                    device.destroy_semaphore(acquire, None);
                    device.destroy_semaphore(semaphore, None);
                }
                return Err(err);
            }
        };
        Ok(Self {
            semaphore,
            acquire,
            ready,
            signaled: 0,
        })
    }

    pub(super) fn value(&mut self, requested: u64) -> u64 {
        let value = requested.max(self.signaled.saturating_add(1));
        self.signaled = value;
        value
    }

    pub(super) fn submit(
        &self,
        device: &ash::Device,
        queue: vk::Queue,
        command: vk::CommandBuffer,
        value: u64,
        wait_acquire: bool,
        signal_ready: bool,
    ) -> Result<(), Error> {
        let fence = unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None) }
            .map_err(sync_err)?;
        let result = submit_fence(
            device,
            queue,
            command,
            self,
            value,
            wait_acquire,
            signal_ready,
            fence,
        );
        let waited = result.and_then(|_| wait(device, fence, self.semaphore, value));
        unsafe { device.destroy_fence(fence, None) };
        waited
    }

    pub(super) fn destroy(&self, device: &ash::Device) {
        unsafe {
            device.destroy_semaphore(self.ready, None);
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
    command: vk::CommandBuffer,
    timeline: &Timeline,
    value: u64,
    wait_acquire: bool,
    signal_ready: bool,
    fence: vk::Fence,
) -> Result<(), Error> {
    let command_info = vk::CommandBufferSubmitInfo::default().command_buffer(command);
    let wait = vk::SemaphoreSubmitInfo::default()
        .semaphore(timeline.acquire)
        .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS);
    let mut signals = vec![
        vk::SemaphoreSubmitInfo::default()
            .semaphore(timeline.semaphore)
            .value(value)
            .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS),
    ];
    if signal_ready {
        signals.push(
            vk::SemaphoreSubmitInfo::default()
                .semaphore(timeline.ready)
                .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS),
        );
    }
    let mut info = vk::SubmitInfo2::default().signal_semaphore_infos(&signals);
    let waits = [wait];
    let commands = [command_info];
    if command != vk::CommandBuffer::null() {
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

fn wait(
    device: &ash::Device,
    fence: vk::Fence,
    timeline: vk::Semaphore,
    value: u64,
) -> Result<(), Error> {
    unsafe { device.wait_for_fences(std::slice::from_ref(&fence), true, WAIT_NS) }
        .map_err(fence_err)?;
    let wait = vk::SemaphoreWaitInfo::default()
        .semaphores(std::slice::from_ref(&timeline))
        .values(std::slice::from_ref(&value));
    unsafe { device.wait_semaphores(&wait, WAIT_NS) }.map_err(fence_err)
}

fn sync_err(result: vk::Result) -> Error {
    eprintln!("vk semaphore: {result:?}");
    Error::Fence
}

fn fence_err(result: vk::Result) -> Error {
    eprintln!("vk fence: {result:?}");
    Error::Fence
}
