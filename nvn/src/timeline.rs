use crate::{Error, context::Context};
use ash::vk;
use std::sync::Arc;

pub(crate) struct Timeline {
    pub ctx: Arc<Context>,
    pub semaphore: vk::Semaphore,
}
impl Timeline {
    pub fn new(ctx: &Arc<Context>) -> Result<Arc<Self>, Error> {
        let mut kind =
            vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
        let semaphore = unsafe {
            ctx.vk.create_semaphore(
                &vk::SemaphoreCreateInfo::default().push_next(&mut kind),
                None,
            )
        }?;
        Ok(Arc::new(Self {
            ctx: ctx.clone(),
            semaphore,
        }))
    }
    pub fn completed(&self) -> Result<u64, Error> {
        Ok(unsafe { self.ctx.vk.get_semaphore_counter_value(self.semaphore) }?)
    }
}
impl Drop for Timeline {
    fn drop(&mut self) {
        unsafe { self.ctx.vk.destroy_semaphore(self.semaphore, None) }
    }
}

/// A physical queue receipt. Waiting needs neither the SDK lock nor the submitting Device borrow.
#[derive(Clone)]
pub struct Submission {
    pub(crate) timeline: Arc<Timeline>,
    pub(crate) value: u64,
}
impl Submission {
    pub fn value(&self) -> u64 {
        self.value
    }
    pub fn completed(&self) -> Result<bool, Error> {
        Ok(self.timeline.completed()? >= self.value)
    }
    pub fn wait_timeout(&self, nanoseconds: u64) -> Result<bool, Error> {
        let sem = [self.timeline.semaphore];
        let values = [self.value];
        let info = vk::SemaphoreWaitInfo::default()
            .semaphores(&sem)
            .values(&values);
        match unsafe { self.timeline.ctx.vk.wait_semaphores(&info, nanoseconds) } {
            Ok(()) => Ok(true),
            Err(vk::Result::TIMEOUT) => Ok(false),
            Err(err) => Err(err.into()),
        }
    }
}
