use crate::{
    Error, Pool, Program, Recorder, Recording, Submission, allocation::Buffer, context::Context,
    map::Maps, program::Compiled, timeline::Timeline,
};
use ash::vk;
use std::{collections::VecDeque, sync::Arc};

pub struct Device {
    ctx: Arc<Context>,
    timeline: Arc<Timeline>,
    pub(crate) maps: Maps,
    pub(crate) uploads: crate::upload_arena::Uploads,
    pub(crate) fault: Arc<Buffer>,
    submitted: u64,
    pending: VecDeque<(u64, Program)>,
    pub(crate) new_images: Vec<std::sync::Weak<crate::surface::Image>>,
}

impl Device {
    pub fn open() -> Result<Self, Error> {
        Self::from_context(Context::open(None)?)
    }
    pub fn open_window(config: crate::WindowConfig<'_>) -> Result<Self, Error> {
        Self::from_context(Context::open(Some(config))?)
    }
    pub fn presenter(&self) -> Result<crate::Presenter, Error> {
        crate::Presenter::new(&self.ctx)
    }
    pub fn caps(&self) -> &crate::GpuCaps {
        &self.ctx.caps
    }
    fn from_context(ctx: Arc<Context>) -> Result<Self, Error> {
        let timeline = Timeline::new(&ctx)?;
        let fault = Buffer::upload(
            &ctx,
            &[1u32, 0, 0, 0, 0, 0, 0, 0x4e564e31]
                .map(u32::to_le_bytes)
                .concat(),
        )?;
        Ok(Self {
            fault,
            uploads: Default::default(),
            ctx,
            timeline,
            maps: Default::default(),
            submitted: 0,
            pending: Default::default(),
            new_images: Vec::new(),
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
        let mut owned = self.begin_recording();
        self.record(&mut owned, record)?;
        self.finish(owned)
    }
    pub fn begin_recording(&self) -> Recording {
        Recording {
            ctx: self.ctx.clone(),
            revision: self.maps.revision,
            used: Default::default(),
            ops: Vec::new(),
            poisoned: false,
            footprint: Default::default(),
        }
    }
    pub fn record<T>(
        &self,
        owned: &mut Recording,
        record: impl FnOnce(&mut Recorder<'_>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        owned.validate(&self.ctx, &self.maps)?;
        owned.poisoned = true;
        let result = record(&mut Recorder {
            ctx: &self.ctx,
            maps: &self.maps,
            uploads: &self.uploads,
            used: &mut owned.used,
            ops: &mut owned.ops,
            footprint: &mut owned.footprint,
        })?;
        owned.poisoned = false;
        Ok(result)
    }
    pub fn finish(&self, mut owned: Recording) -> Result<Program, Error> {
        owned.validate(&self.ctx, &self.maps)?;
        Compiled::finish(owned)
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
        let init = if self.new_images.is_empty() {
            None
        } else {
            Some(self.compile(|r| {
                r.ops.extend(
                    self.new_images
                        .iter()
                        .filter_map(std::sync::Weak::upgrade)
                        .map(|img| crate::commands::Op::InitializeImage(crate::Surface(img))),
                );
                Ok(())
            })?)
        };
        let buffers: Vec<_> = init
            .iter()
            .chain(lists)
            .map(|p| vk::CommandBufferSubmitInfo::default().command_buffer(p.0.cmd))
            .collect();
        let receipt = self.enqueue(&buffers, None, None, vk::Fence::null())?;
        self.new_images.clear();
        if let Some(init) = init {
            self.pending.push_back((receipt.value, init));
        }
        self.pending.extend(lists.iter().map(|p| {
            p.0.accepted(receipt.value);
            (receipt.value, p.clone())
        }));
        Ok(receipt)
    }
    /// Order future accesses after this producer without parking the submitting CPU.
    pub fn queue_wait(&mut self, s: &Submission) -> Result<Submission, Error> {
        if !Arc::ptr_eq(&self.timeline, &s.timeline) {
            return Err(Error::WrongDevice);
        }
        self.enqueue(
            &[],
            Some(
                vk::SemaphoreSubmitInfo::default()
                    .semaphore(self.timeline.semaphore)
                    .value(s.value)
                    .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS),
            ),
            None,
            vk::Fence::null(),
        )
    }
    pub(crate) fn submit_present(
        &mut self,
        command: vk::CommandBuffer,
        acquired: vk::Semaphore,
        rendered: vk::Semaphore,
        retire: vk::Fence,
    ) -> Result<Submission, Error> {
        let buffer = [vk::CommandBufferSubmitInfo::default().command_buffer(command)];
        let wait = vk::SemaphoreSubmitInfo::default()
            .semaphore(acquired)
            .stage_mask(vk::PipelineStageFlags2::ALL_TRANSFER);
        self.enqueue(&buffer, Some(wait), Some(rendered), retire)
    }
    pub(crate) fn context(&self) -> &Arc<Context> {
        &self.ctx
    }
    fn enqueue(
        &mut self,
        buffers: &[vk::CommandBufferSubmitInfo],
        wait: Option<vk::SemaphoreSubmitInfo>,
        signal: Option<vk::Semaphore>,
        fence: vk::Fence,
    ) -> Result<Submission, Error> {
        let value = self
            .submitted
            .checked_add(1)
            .ok_or(Error::Invalid("timeline exhausted"))?;
        if self.pending.len() >= 64 && value % 16 == 0 {
            self.retire()?;
        }
        let stages = vk::PipelineStageFlags2::ALL_COMMANDS;
        let signals = [
            vk::SemaphoreSubmitInfo::default()
                .semaphore(self.timeline.semaphore)
                .value(value)
                .stage_mask(stages),
            vk::SemaphoreSubmitInfo::default()
                .semaphore(signal.unwrap_or_default())
                .stage_mask(stages),
        ];
        let submit = [vk::SubmitInfo2::default()
            .command_buffer_infos(buffers)
            .wait_semaphore_infos(wait.as_slice())
            .signal_semaphore_infos(&signals[..1 + usize::from(signal.is_some())])];
        unsafe { self.ctx.vk.queue_submit2(self.ctx.queue, &submit, fence) }?;
        self.submitted = value;
        Ok(Submission {
            timeline: self.timeline.clone(),
            value,
        })
    }
    pub fn retire(&mut self) -> Result<u64, Error> {
        let completed = self.timeline.completed()?;
        self.release(completed);
        Ok(completed)
    }
    fn release(&mut self, value: u64) {
        while self.pending.front().is_some_and(|p| p.0 <= value) {
            self.pending.pop_front();
        }
    }
    pub fn wait(&mut self, s: &Submission) -> Result<(), Error> {
        if !Arc::ptr_eq(&self.timeline, &s.timeline) {
            return Err(Error::WrongDevice);
        }
        if !s.wait_timeout(u64::MAX)? {
            return Err(vk::Result::TIMEOUT.into());
        }
        self.release(s.value);
        Ok(())
    }

    /// An explicit CPU reader gets a private copy after the copy's own receipt.
    pub fn read(&mut self, guest: u64, size: u64) -> Result<Vec<u8>, Error> {
        if size == 0 {
            return Ok(Vec::new());
        }
        self.begin_read(guest, size)?.finish()
    }
    pub fn write(&mut self, guest: u64, bytes: &[u8]) -> Result<Submission, Error> {
        let list = self.compile(|r| r.upload(guest, bytes))?;
        self.submit(&[list])
    }
    pub fn begin_read(&mut self, guest: u64, size: u64) -> Result<crate::Readback, Error> {
        self.begin_read_ranges(&[(guest, size)])
    }
    /// Pack only the observed bytes into one staging allocation under one producer receipt.
    pub fn begin_read_ranges(&mut self, ranges: &[(u64, u64)]) -> Result<crate::Readback, Error> {
        use crate::{allocation::Span, commands::Op};
        let bytes = ranges.iter().try_fold(0u64, |n, (_, size)| {
            n.checked_add(*size)
                .ok_or(Error::Invalid("readback overflow"))
        })?;
        let stage = Buffer::new(&self.ctx, bytes, true)?;
        let list = self.compile(|r| {
            let all = Span {
                buffer: stage.clone(),
                offset: 0,
                len: bytes,
            };
            let mut offset = 0;
            for &(source, n) in ranges {
                if n != 0 {
                    r.download(source, all.slice(offset, n))?;
                    offset += n;
                }
            }
            r.ops.push(Op::HostRead(all));
            Ok(())
        })?;
        let ticket = self.submit(&[list])?;
        Ok(crate::Readback { stage, ticket })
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
        }
    }
}
