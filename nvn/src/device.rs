use crate::{
    Error, Pool, Program, Recorder, allocation::Buffer, context::Context, map::Maps,
    program::Compiled,
};
use ash::vk;
use std::{collections::VecDeque, sync::Arc};

/// A physical queue receipt. It does not publish bytes into guest RAM.
#[derive(Clone)]
pub struct Submission {
    ctx: Arc<Context>,
    value: u64,
}
impl Submission {
    pub fn value(&self) -> u64 {
        self.value
    }
}

pub struct Device {
    ctx: Arc<Context>,
    timeline: vk::Semaphore,
    maps: Maps,
    submitted: u64,
    pending: VecDeque<(u64, Program)>,
}

impl Device {
    pub fn open() -> Result<Self, Error> {
        let ctx = Context::open()?;
        let mut kind =
            vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
        let timeline = unsafe {
            ctx.vk.create_semaphore(
                &vk::SemaphoreCreateInfo::default().push_next(&mut kind),
                None,
            )
        }?;
        Ok(Self {
            ctx,
            timeline,
            maps: Default::default(),
            submitted: 0,
            pending: Default::default(),
        })
    }
    pub fn name(&self) -> &str {
        &self.ctx.name
    }
    pub fn pool(&self, bytes: u64) -> Result<Pool, Error> {
        Buffer::new(&self.ctx, bytes, false).map(Pool)
    }
    pub fn map(&mut self, guest: u64, pool: &Pool, offset: u64, size: u64) -> Result<(), Error> {
        if !Arc::ptr_eq(&pool.0.ctx, &self.ctx) {
            return Err(Error::WrongDevice);
        }
        self.maps.map(guest, pool, offset, size)
    }
    pub fn unmap(&mut self, start: u64) -> Result<(), Error> {
        self.maps.unmap(start)
    }

    /// Create an independent GPU surface from packed device bytes. The one-time layout
    /// transition and initial copy are accepted together before the handle escapes.
    pub fn import_surface(
        &mut self,
        source: u64,
        width: u32,
        height: u32,
        format: crate::ColourFormat,
    ) -> Result<(crate::Surface, Submission), Error> {
        let surface = crate::surface::Image::new(&self.ctx, width, height, format)?;
        let list =
            self.compile(|r| r.image_copy(source, &surface, crate::surface::Transfer::Initialise))?;
        let done = self.submit(&[list])?;
        Ok((surface, done))
    }

    pub fn compile(
        &self,
        record: impl FnOnce(&mut Recorder<'_>) -> Result<(), Error>,
    ) -> Result<Program, Error> {
        let mut r = Recorder {
            ctx: &self.ctx,
            maps: &self.maps,
            used: Default::default(),
            ops: Vec::new(),
        };
        record(&mut r)?;
        Compiled::finish(r)
    }
    /// Accept one or more native programs in one driver call. No guest opcode dispatch.
    pub fn submit(&mut self, lists: &[Program]) -> Result<Submission, Error> {
        if lists.is_empty() {
            return Err(Error::Invalid("empty submission"));
        }
        for p in lists {
            if !Arc::ptr_eq(&p.0.ctx, &self.ctx) {
                return Err(Error::WrongDevice);
            }
            p.0.validate(&self.maps)?;
        }
        let value = self
            .submitted
            .checked_add(1)
            .ok_or(Error::Invalid("timeline exhausted"))?;
        if self.pending.len() >= 64 && value % 16 == 0 {
            self.retire()?;
        }
        let buffers: Vec<_> = lists
            .iter()
            .map(|p| vk::CommandBufferSubmitInfo::default().command_buffer(p.0.cmd))
            .collect();
        let signal = [vk::SemaphoreSubmitInfo::default()
            .semaphore(self.timeline)
            .value(value)
            .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)];
        let submit = [vk::SubmitInfo2::default()
            .command_buffer_infos(&buffers)
            .signal_semaphore_infos(&signal)];
        unsafe {
            self.ctx
                .vk
                .queue_submit2(self.ctx.queue, &submit, vk::Fence::null())
        }?;
        self.submitted = value;
        self.pending
            .extend(lists.iter().map(|p| (value, p.clone())));
        Ok(Submission {
            ctx: self.ctx.clone(),
            value,
        })
    }
    pub fn retire(&mut self) -> Result<u64, Error> {
        let completed = unsafe { self.ctx.vk.get_semaphore_counter_value(self.timeline) }?;
        self.release(completed);
        Ok(completed)
    }
    fn release(&mut self, value: u64) {
        while self.pending.front().is_some_and(|p| p.0 <= value) {
            self.pending.pop_front();
        }
    }
    pub fn wait(&mut self, s: &Submission) -> Result<(), Error> {
        if !Arc::ptr_eq(&self.ctx, &s.ctx) {
            return Err(Error::WrongDevice);
        }
        let sem = [self.timeline];
        let values = [s.value];
        unsafe {
            self.ctx.vk.wait_semaphores(
                &vk::SemaphoreWaitInfo::default()
                    .semaphores(&sem)
                    .values(&values),
                u64::MAX,
            )
        }?;
        self.release(s.value);
        Ok(())
    }

    /// An explicit CPU reader gets a private copy after the copy's own receipt.
    pub fn read(&mut self, guest: u64, size: u64) -> Result<Vec<u8>, Error> {
        if size == 0 {
            return Ok(Vec::new());
        }
        let out = Buffer::new(&self.ctx, size, true)?;
        let list = self.compile(|r| r.download(guest, out.clone()))?;
        let ticket = self.submit(&[list])?;
        self.wait(&ticket)?;
        out.published_bytes()
    }
}
impl Drop for Device {
    fn drop(&mut self) {
        // Only shutdown drains the physical queue. Keep native command pools and their
        // allocations alive across user handle drops until physical completion.
        unsafe {
            if let Err(e) = self.ctx.vk.queue_wait_idle(self.ctx.queue) {
                eprintln!("nvn: queue shutdown: {e:?}")
            }
            self.ctx.vk.destroy_semaphore(self.timeline, None);
        }
    }
}
