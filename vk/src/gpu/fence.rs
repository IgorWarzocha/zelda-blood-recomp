//! Hardware fence and timeline semaphore.

use ash::vk;

use crate::error::Error;

const WAIT_NS: u64 = 5_000_000_000;

pub(super) struct Timeline {
    pub(super) semaphore: vk::Semaphore,
    pub(super) signaled: std::sync::atomic::AtomicU64,
    acquired: std::sync::atomic::AtomicU64,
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
            acquired: std::sync::atomic::AtomicU64::new(0),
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
        use std::sync::atomic::Ordering;
        let value =
            unsafe { device.get_semaphore_counter_value(self.semaphore) }.map_err(fence_err)?;
        let acquired = self.acquired.load(Ordering::Acquire);
        if value <= acquired {
            return Ok(acquired);
        }
        // A counter observation is not our host-consumer boundary. Acquire
        // only this already-observed prefix, without blocking for newer work,
        // before exposing mapped results or recycling any submitted resource.
        let semaphores = [self.semaphore];
        let values = [value];
        let info = vk::SemaphoreWaitInfo::default()
            .semaphores(&semaphores)
            .values(&values);
        match unsafe { device.wait_semaphores(&info, 0) } {
            Ok(()) => {
                self.acquired.fetch_max(value, Ordering::AcqRel);
                Ok(self.acquired.load(Ordering::Acquire))
            }
            Err(vk::Result::TIMEOUT) => {
                static REPORTED: std::sync::Once = std::sync::Once::new();
                REPORTED.call_once(|| eprintln!("vk: observed timeline counter is not yet host-acquired; retaining prior completed prefix and resources"));
                Ok(self.acquired.load(Ordering::Acquire))
            }
            Err(error) => Err(fence_err(error)),
        }
    }

    pub(super) fn wait_value(&self, device: &ash::Device, value: u64) -> Result<(), Error> {
        let semaphores = [self.semaphore];
        let values = [value];
        let info = vk::SemaphoreWaitInfo::default()
            .semaphores(&semaphores)
            .values(&values);
        unsafe { device.wait_semaphores(&info, WAIT_NS) }.map_err(fence_err)?;
        self.acquired
            .fetch_max(value, std::sync::atomic::Ordering::AcqRel);
        Ok(())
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
    fence: vk::Fence,
) -> Result<(), Error> {
    let commands: Vec<_> = commands
        .iter()
        .map(|&command| vk::CommandBufferSubmitInfo::default().command_buffer(command))
        .collect();
    let waits: Vec<_> = wait_acquire
        .into_iter()
        .map(|semaphore| {
            vk::SemaphoreSubmitInfo::default()
                .semaphore(semaphore)
                .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        })
        .collect();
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
