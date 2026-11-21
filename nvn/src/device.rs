use crate::{
    Error, Pool, Program, Recorder, Recording, Submission,
    allocation::Buffer,
    context::Context,
    fault::{Bank, Faults},
    map::Maps,
    program::{Compiled, window_trace},
    timeline::Timeline,
};
use ash::vk;
use std::{
    borrow::Cow,
    collections::VecDeque,
    sync::{Arc, atomic::Ordering},
};

pub struct Device {
    retirement: crate::retirement::Retirement,
    barrier: Option<Program>,
    pub(crate) rates: crate::rate::Rates,
    pub(crate) null_pipeline: Option<crate::Pipeline>,
    pub(crate) timestamps: Option<crate::timestamp::Clock>,
    tiling: std::sync::OnceLock<Arc<crate::tiling::Workspace>>,
    astc: crate::astc::Decoder,
    ctx: Arc<Context>,
    timeline: Arc<Timeline>,
    pub(crate) maps: Maps,
    pub(crate) uploads: crate::upload_arena::Uploads,
    pub(crate) readbacks: crate::readback::Arena,
    pub(crate) shader_data: crate::upload_arena::Uploads,
    pub(crate) fault: Arc<Bank>,
    faults: Faults,
    probe: crate::program::probe::Probe,
    pub(crate) window_trace: window_trace::Trace,
    submitted: u64,
    pending: VecDeque<(u64, Program)>,
    pub(crate) new_images: Vec<std::sync::Weak<crate::surface::Image>>,
}

impl Device {
    pub fn on_renderer(renderer: &native_vk::GameRenderer) -> Result<Self, Error> {
        Self::from_context(Context::on_renderer(renderer))
    }
    pub fn caps(&self) -> &crate::GpuCaps {
        &self.ctx.caps
    }
    pub fn work_progress(&self) -> impl Fn() -> Option<crate::context::work::WorkSnapshot> + use<> {
        let work = self.ctx.work.clone();
        let queue = Arc::downgrade(&self.timeline);
        move || Some(work.snapshot(queue.upgrade()?.observed()))
    }
    fn from_context(ctx: Arc<Context>) -> Result<Self, Error> {
        let timeline = Timeline::new(&ctx)?;
        let fault = Bank::new(&ctx)?;
        Ok(Self {
            retirement: crate::retirement::Retirement::start()?,
            barrier: None,
            rates: Default::default(),
            null_pipeline: None,
            timestamps: None,
            astc: Default::default(),
            tiling: Default::default(),
            fault,
            faults: Default::default(),
            probe: Default::default(),
            window_trace: Default::default(),
            uploads: Default::default(),
            readbacks: Default::default(),
            shader_data: crate::upload_arena::Uploads::shader_data(),
            ctx,
            timeline,
            maps: Default::default(),
            submitted: 0,
            pending: Default::default(),
            new_images: Vec::new(),
        })
    }
    /// Capture GPU program endpoints only during the host's diagnostic window.
    pub fn profile_programs(&mut self, generation: fn() -> u64) {
        self.probe.arm(generation);
    }
    pub fn name(&self) -> &str {
        &self.ctx.name
    }
    pub fn pool(&self, bytes: u64, cpu_visible: bool) -> Result<Pool, Error> {
        Buffer::pool(&self.ctx, bytes, cpu_visible).map(Pool)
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
    pub fn barrier_program(&mut self) -> Result<Program, Error> {
        if let Some(program) = &self.barrier {
            return Ok(program.clone());
        }
        let mut recording = self.begin_recording();
        recording.barrier();
        let program = self.finish(recording)?;
        self.barrier = Some(program.clone());
        Ok(program)
    }
    pub fn begin_recording(&self) -> Recording {
        Recording {
            timestamp_count: 0,
            ctx: self.ctx.clone(),
            revision: self.maps.revision,
            used: Default::default(),
            ops: Default::default(),
            pending: Vec::new(),
            poisoned: false,
            footprint: Default::default(),
            physical: Vec::new(),
            uploads: Vec::new(),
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
            timestamp_ready: self.timestamps.is_some(),
            timestamp_count: &mut owned.timestamp_count,
            ctx: &self.ctx,
            maps: &self.maps,
            uploads: &self.uploads,
            astc: &self.astc,
            tiling: &self.tiling,
            used: &mut owned.used,
            ops: &mut owned.ops,
            pending: &mut owned.pending,
            footprint: &mut owned.footprint,
            physical: &mut owned.physical,
            prepared_uploads: &mut owned.uploads,
        })?;
        owned.poisoned = false;
        Ok(result)
    }
    pub fn finish(&self, mut owned: Recording) -> Result<Program, Error> {
        owned.validate(&self.ctx, &self.maps)?;
        if !owned.pipelines_ready()? {
            return Err(Error::Invalid("recording has an unresolved pipeline"));
        }
        let ops = owned.ops.len() as u64;
        let program = Compiled::finish(owned, self.timestamps.as_ref(), self.window_trace.extent)?;
        self.ctx.work.ops.fetch_add(ops, Ordering::Relaxed);
        Ok(program)
    }
    /// Accept one or more native programs in one driver call. No guest opcode dispatch.
    pub fn submit(&mut self, lists: &[Program]) -> Result<Submission, Error> {
        if lists.is_empty() {
            return Err(Error::Invalid("empty submission"));
        }
        self.timeline.check_alive()?;
        let mut shaders = false;
        let mut timestamps = false;
        let mut scene = false;
        self.ctx.preflight_memory(0)?;
        for p in lists {
            if !Arc::ptr_eq(&p.0.ctx, &self.ctx) {
                return Err(Error::WrongDevice);
            }
            p.0.validate(&self.maps)?;
            if !p.0.uploads_ready()? {
                return Err(Error::Invalid("issuing uninitialized native shader data"));
            }
            let encoding = p.0.encoding()?;
            shaders |= encoding.has_shaders;
            timestamps |= encoding.has_timestamps();
            scene |= encoding.has_scene();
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
        let mut cuts = self.window_trace.prepare_cuts(self, lists);
        let ordered = cuts.interleave(lists);
        let mut buffers = Vec::with_capacity(
            ordered.len()
                + usize::from(init.is_some())
                + usize::from(shaders)
                + usize::from(timestamps),
        );
        buffers.extend(init.iter().chain(ordered.iter()).map(|p| {
            vk::CommandBufferSubmitInfo::default().command_buffer(p.0.encoding().unwrap().cmd)
        }));
        let probe = if self.probe.generation.is_some() {
            let mut sampled = Vec::new();
            let lists = if let Some(init) = &init {
                sampled.push(init.clone());
                sampled.extend_from_slice(&ordered);
                sampled.as_slice()
            } else {
                ordered.as_ref()
            };
            self.probe
                .begin(&self.ctx, lists, self.submitted.saturating_add(1))?
        } else {
            None
        };
        if let Some(sample) = &probe {
            sample.interleave(&mut buffers);
        }
        if scene {
            for program in lists {
                program.0.encoding()?.claim_scene()?;
            }
        }
        let programs = ordered.len() + usize::from(init.is_some());
        let receipt = match self.enqueue(Cow::Owned(buffers), None, shaders, timestamps) {
            Ok(receipt) => receipt,
            Err(error) => {
                self.probe.discard_lineage();
                if matches!(error, Error::Vulkan(vk::Result::ERROR_DEVICE_LOST)) {
                    self.pending.extend(
                        init.iter()
                            .chain(ordered.iter())
                            .map(|p| (u64::MAX, p.clone())),
                    );
                    if let Some(sample) = probe {
                        self.probe.retain(u64::MAX, sample);
                    }
                }
                return Err(error);
            }
        };
        if let Some(sample) = probe {
            self.probe.retain(receipt.value, sample);
        }
        self.new_images.clear();
        if let Some(init) = init {
            self.pending.push_back((receipt.value, init));
        }
        self.pending
            .extend(cuts.programs().map(|p| (receipt.value, p.clone())));
        let window_trace = &mut self.window_trace;
        let trace_active = window_trace.active();
        self.pending
            .extend(lists.iter().enumerate().map(|(index, p)| {
                let encoding = p.0.encoding().unwrap();
                encoding.accepted(receipt.value);
                if trace_active {
                    cuts.accepted(window_trace, receipt.value, index);
                    window_trace.accepted(receipt.value, index, &encoding.window_writes);
                }
                (receipt.value, p.clone())
            }));
        self.ctx
            .work
            .programs
            .fetch_add(programs as u64, Ordering::Relaxed);
        Ok(receipt)
    }
    /// Order future accesses after this producer without parking the submitting CPU.
    pub fn queue_wait(&mut self, s: &Submission) -> Result<Submission, Error> {
        if !Arc::ptr_eq(&self.timeline, &s.timeline) {
            return Err(Error::WrongDevice);
        }
        self.enqueue(
            Cow::Borrowed(&[]),
            Some(
                vk::SemaphoreSubmitInfo::default()
                    .semaphore(self.timeline.semaphore)
                    .value(s.value)
                    .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS),
            ),
            false,
            false,
        )
    }
    pub(crate) fn after_external_copy(&mut self) -> Result<Submission, Error> {
        // The original renderer has submitted the guest image read on this exact
        // queue. Fence that prefix for guest texture reuse, not compositor WSI.
        self.enqueue(Cow::Borrowed(&[]), None, false, false)
    }
    /// Capture the last shader verdict ordered before this WSI blit. Keep this
    /// receipt with the frame; a later lookup would include unrelated producers.
    pub fn present_fault_dependency(&self) -> Option<Submission> {
        let last = self.faults.last.as_ref()?;
        Some(Submission {
            timeline: self.timeline.clone(),
            value: last.value,
            verdict: Some(last.clone()),
        })
    }
    pub(crate) fn context(&self) -> &Arc<Context> {
        &self.ctx
    }
    fn enqueue(
        &mut self,
        mut buffers: Cow<'_, [vk::CommandBufferSubmitInfo<'_>]>,
        wait: Option<vk::SemaphoreSubmitInfo>,
        shaders: bool,
        timestamps: bool,
    ) -> Result<Submission, Error> {
        let value = self
            .submitted
            .checked_add(1)
            .ok_or(Error::Invalid("timeline exhausted"))?;
        self.timeline.check_alive()?;
        self.faults.status()?;
        if !self.pending.is_empty() && value.is_multiple_of(16) {
            self.retire()?;
        }
        let snapshot = if shaders {
            let slot = self.faults.prepare(&self.fault)?;
            buffers
                .to_mut()
                .push(vk::CommandBufferSubmitInfo::default().command_buffer(slot.command()));
            Some(slot)
        } else {
            None
        };
        let epoch = if timestamps {
            let clock = self.timestamps.as_mut().expect("installed timestamp clock");
            let slot = self.timeline.track(clock.prepare())?;
            buffers.to_mut().insert(
                0,
                vk::CommandBufferSubmitInfo::default().command_buffer(slot.command),
            );
            Some(slot)
        } else {
            None
        };
        let signals = [vk::SemaphoreSubmitInfo::default()
            .semaphore(self.timeline.semaphore)
            .value(value)
            .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)];
        let submit = [vk::SubmitInfo2::default()
            .command_buffer_infos(&buffers)
            .wait_semaphore_infos(wait.as_slice())
            .signal_semaphore_infos(&signals)];
        let submitted = unsafe { self.ctx.renderer.submit(&submit, vk::Fence::null(), value) };
        if let Err(error) = submitted {
            if let Some(slot) = epoch {
                self.timestamps
                    .as_mut()
                    .unwrap()
                    .cancel(slot, error == vk::Result::ERROR_DEVICE_LOST);
            }
            if let Some(snapshot) = snapshot {
                self.faults
                    .cancel(snapshot, error == vk::Result::ERROR_DEVICE_LOST);
            }
            return self.timeline.track(Err(error.into()));
        }
        self.submitted = value;
        self.ctx.work.submitted.store(value, Ordering::Relaxed);
        if let Some(slot) = epoch {
            self.timestamps.as_mut().unwrap().accept(value, slot);
        }
        if let Some(snapshot) = snapshot {
            self.faults.accept(value, snapshot);
        }
        Ok(Submission {
            timeline: self.timeline.clone(),
            value,
            verdict: self.faults.last.clone(),
        })
    }
    pub fn retire(&mut self) -> Result<u64, Error> {
        let completed = self.timeline.completed()?;
        self.release(completed)?;
        Ok(completed)
    }
    fn release(&mut self, value: u64) -> Result<(), Error> {
        self.probe.retire(value);
        if let Some(clock) = &mut self.timestamps {
            clock.retire(value);
        }
        let count = self.pending.partition_point(|p| p.0 <= value);
        if count != 0 {
            let completed = self.pending.drain(..count).collect::<Vec<_>>();
            self.retirement.release("physical", count, completed, || {
                self.ctx.renderer.device_memory_budget()
            });
        }
        self.timeline.track(self.faults.retire(value))
    }

    /// Relinquish issued host list owners. Physical submissions have their
    /// own references and remain pending until the device completes them.
    pub fn release_issue_owners(&self, programs: usize, owners: impl Send + 'static) {
        self.retirement.release("issued", programs, owners, || {
            self.ctx.renderer.device_memory_budget()
        });
    }
    pub fn wait(&mut self, s: &Submission) -> Result<(), Error> {
        if !Arc::ptr_eq(&self.timeline, &s.timeline) {
            return Err(Error::WrongDevice);
        }
        if !s.wait_physical(u64::MAX)? {
            return Err(vk::Result::TIMEOUT.into());
        }
        self.release(s.value)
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
        use crate::{commands::Op, readback::Release};
        let bytes = ranges.iter().try_fold(0u64, |n, (_, size)| {
            n.checked_add(*size)
                .ok_or(Error::Invalid("readback overflow"))
        })?;
        let stage = self.readbacks.take(&self.ctx, bytes, 4)?;
        let list = self.compile(|r| {
            let all = stage.span();
            let mut offset = 0;
            for &(source, n) in ranges {
                if n != 0 {
                    r.download(source, all.slice(offset, n))?;
                    offset += n;
                }
            }
            r.ops.push(Op::HostRead(Release::Leased(stage.clone())));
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
            let _queue = self.ctx.renderer.queue_lock();
            if let Err(e) = self.ctx.vk.queue_wait_idle(self.ctx.queue) {
                eprintln!("nvn: queue shutdown: {e:?}")
            }
        }
    }
}
