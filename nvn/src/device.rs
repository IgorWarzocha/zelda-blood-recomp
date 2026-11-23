use crate::{
    Error, Pool, Preparation, Program, Recorder, Recording, Submission, context::Context,
    fault::Faults, map::Maps, program::window_trace, timeline::Timeline,
};
use ash::vk;
use std::{
    borrow::Cow,
    collections::VecDeque,
    sync::{Arc, atomic::Ordering},
};

mod aux_commands;
mod host_timestamps;
mod raw_observer_probe;
mod submit;
mod texture_lane;
pub(crate) mod texture_producer;

pub struct Device {
    samples: crate::samples::Ledger,
    pub(crate) native_tapes: Arc<crate::program::tapes::Cache>,
    retirement: crate::retirement::Retirement,
    pub(crate) preparation: Preparation,
    pub(crate) timestamps: Option<crate::timestamp::Clock>,
    ctx: Arc<Context>,
    timeline: Arc<Timeline>,
    pub(crate) maps: Maps,
    pub(crate) readbacks: crate::readback::Arena,
    faults: Faults,
    pub(crate) predicates: Option<Arc<crate::predicate::Engine>>,
    pub(crate) events: Option<Arc<crate::event::Engine>>,
    probe: crate::program::probe::Probe,
    raw_observer_probe: raw_observer_probe::Probe,
    host_timestamps: host_timestamps::Demand,
    pub(crate) window_trace: window_trace::Trace,
    pub(crate) world_trace: Option<Box<crate::program::world_trace::Trace>>,
    pub(crate) postprocess_lineage: Option<crate::scene::PostprocessLineage>,
    submitted: u64,
    deferred_graphics_wait: Option<u64>,
    pending: VecDeque<(u64, Program)>,
    texture_consumers: texture_lane::Consumers,
    pub(crate) new_images: Vec<std::sync::Weak<crate::surface::Image>>,
}

impl Device {
    pub fn on_renderer(renderer: &native_vk::GameRenderer) -> Result<Self, Error> {
        Self::from_context(Context::on_renderer(renderer))
    }
    pub fn caps(&self) -> &crate::GpuCaps {
        self.preparation.caps()
    }
    pub(crate) fn observed_completion(&self) -> u64 {
        self.timeline.observed()
    }
    pub fn graphics_storage_dma_buf(&self) -> Option<&native_vk::graphics::GraphicsStorageImport> {
        self.ctx.renderer.graphics_storage_dma_buf()
    }
    pub fn preparation(&self) -> Preparation {
        self.preparation.clone()
    }
    pub fn work_progress(&self) -> impl Fn() -> Option<crate::context::work::WorkSnapshot> + use<> {
        let work = self.ctx.work.clone();
        let queue = Arc::downgrade(&self.timeline);
        move || Some(work.snapshot(queue.upgrade()?.observed()))
    }
    fn from_context(ctx: Arc<Context>) -> Result<Self, Error> {
        let timeline = Timeline::new(&ctx)?;
        let maps = Maps::default();
        let preparation = Preparation::new(ctx.clone(), maps.clone(), timeline.clone())?;
        Ok(Self {
            samples: Default::default(),
            native_tapes: Default::default(),
            retirement: crate::retirement::Retirement::start()?,
            preparation,
            timestamps: None,
            faults: Default::default(),
            predicates: None,
            events: None,
            probe: Default::default(),
            raw_observer_probe: Default::default(),
            host_timestamps: Default::default(),
            window_trace: Default::default(),
            world_trace: None,
            postprocess_lineage: None,
            readbacks: Default::default(),
            ctx,
            timeline,
            maps,
            submitted: 0,
            deferred_graphics_wait: None,
            pending: Default::default(),
            texture_consumers: Default::default(),
            new_images: Vec::new(),
        })
    }
    /// Capture GPU program endpoints only during the host's diagnostic window.
    pub fn profile_programs(&mut self, generation: fn() -> u64) {
        self.probe.arm(generation);
    }
    /// Capture original writers to this observed release's storage in the
    /// selected causal trace. Returns its allocation identity for trace joins.
    pub fn watch_raw_host_observer(&mut self, slice: &crate::PhysicalSlice) -> usize {
        self.raw_observer_probe.watch(slice)
    }

    /// An actual SDK timestamp read selected this original mapped storage.
    pub fn observe_timestamp_storage(&mut self, slice: &crate::PhysicalSlice) {
        self.host_timestamps.observed(slice);
    }
    pub fn name(&self) -> &str {
        &self.ctx.name
    }
    pub fn pool(&self, bytes: u64, cpu_visible: bool) -> Result<Pool, Error> {
        self.preparation.pool(bytes, cpu_visible)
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
        self.preparation.barrier_program()
    }
    pub fn barrier_program_scoped(&self, barrier: crate::Barrier) -> Result<Program, Error> {
        self.preparation.barrier_program_scoped(barrier)
    }

    pub fn begin_recording(&self) -> Recording {
        self.preparation.begin_recording()
    }
    pub fn record<T>(
        &self,
        owned: &mut Recording,
        record: impl FnOnce(&mut Recorder<'_>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.preparation
            .record_mapped(owned, Some(&self.maps), record)
    }
    pub fn finish(&self, owned: Recording) -> Result<Program, Error> {
        self.preparation.finish(owned)
    }
    /// Retain only logical recording completion, independently of the queue owner.
    pub fn sealing(&self) -> crate::Sealing {
        self.preparation.sealing()
    }

    /// Seal a logical queue source; ordered issue selects its physical group.
    pub fn finish_linkable(&self, owned: Recording) -> Result<Program, Error> {
        self.preparation.finish_linkable(owned)
    }
    /// Order future accesses after this producer without parking the submitting CPU.
    pub fn queue_wait(&mut self, s: &Submission) -> Result<Submission, Error> {
        let wait = self.queue_wait_info(s)?;
        self.enqueue(Cow::Borrowed(&[]), &[(0, wait)], false, false, Vec::new())
    }

    /// A wait at the end of an idle prefix has no commands to execute. Its
    /// completion is covered by the existing all-commands graphics tail,
    /// but its memory dependency must still reach the next physical consumer.
    pub fn defer_graphics_wait(&mut self, producer: &Submission) -> Result<Submission, Error> {
        self.queue_wait_info(producer)?;
        debug_assert!(producer.value <= self.submitted);
        self.timeline.check_alive()?;
        self.faults.status()?;
        let wait = self.deferred_graphics_wait.get_or_insert(0);
        *wait = (*wait).max(producer.value);
        Ok(Submission {
            timeline: self.timeline.clone(),
            value: self.submitted,
            verdict: self.faults.last.clone(),
            released_timestamps: None,
        })
    }

    pub(crate) fn flush_graphics_wait(&mut self) -> Result<(), Error> {
        if self.deferred_graphics_wait.is_some() {
            self.enqueue(Cow::Borrowed(&[]), &[], false, false, Vec::new())?;
        }
        Ok(())
    }

    pub(super) fn queue_wait_info(
        &self,
        s: &Submission,
    ) -> Result<vk::SemaphoreSubmitInfo<'static>, Error> {
        if !Arc::ptr_eq(&self.timeline, &s.timeline) {
            return Err(Error::WrongDevice);
        }
        Ok(self.graphics_wait_info(s.value))
    }

    fn graphics_wait_info(&self, value: u64) -> vk::SemaphoreSubmitInfo<'static> {
        vk::SemaphoreSubmitInfo::default()
            .semaphore(self.timeline.semaphore)
            .value(value)
            .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
    }
    pub(crate) fn after_external_copy(&mut self) -> Result<Submission, Error> {
        // The original renderer has submitted the guest image read on this exact
        // queue. Fence that prefix for guest texture reuse, not compositor WSI.
        self.enqueue(Cow::Borrowed(&[]), &[], false, false, Vec::new())
    }
    /// Capture the last shader verdict ordered before this WSI blit. Keep this
    /// receipt with the frame; a later lookup would include unrelated producers.
    pub fn present_fault_dependency(&self) -> Option<Submission> {
        let last = self.faults.last.as_ref()?;
        Some(Submission {
            timeline: self.timeline.clone(),
            value: last.value,
            verdict: Some(last.clone()),
            released_timestamps: None,
        })
    }
    pub(crate) fn context(&self) -> &Arc<Context> {
        &self.ctx
    }
    fn enqueue(
        &mut self,
        mut buffers: Cow<'_, [vk::CommandBufferSubmitInfo<'_>]>,
        waits: &[(usize, vk::SemaphoreSubmitInfo<'_>)],
        shaders: bool,
        timestamps: bool,
        diagnostics: Vec<crate::predicate::diagnostic::Item>,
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
        let snapshot = if shaders || !diagnostics.is_empty() {
            let slot = self
                .faults
                .prepare(&self.preparation.0.fault, diagnostics)?;
            if let Some(command) = slot.diagnostic_command() {
                buffers
                    .to_mut()
                    .push(vk::CommandBufferSubmitInfo::default().command_buffer(command));
            }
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
        let deferred = self.deferred_graphics_wait;
        let own_wait = waits
            .first()
            .filter(|(at, wait)| *at == 0 && wait.semaphore == self.timeline.semaphore);
        let single;
        let mut merged = Cow::Borrowed(waits);
        if let Some(producer) = deferred {
            if let Some((_, existing)) = own_wait {
                if producer > existing.value {
                    merged.to_mut()[0].1.value = producer;
                }
            } else {
                single = [(0, self.graphics_wait_info(producer))];
                if waits.is_empty() {
                    merged = Cow::Borrowed(&single);
                } else {
                    let mut with_wait = Vec::with_capacity(waits.len() + 1);
                    with_wait.extend(single);
                    with_wait.extend_from_slice(waits);
                    merged = Cow::Owned(with_wait);
                }
            }
        }
        let submitted = submit::queue(
            &self.ctx,
            &buffers,
            &merged,
            own_wait.is_none() && deferred.is_none(),
            epoch.is_some(),
            &signals,
            value,
        );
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
        self.deferred_graphics_wait = None;
        if let Some(producer) = deferred {
            platform::frame_trace::event(
                "nvn_wait_carried",
                format_args!(
                    "producer={producer} batch={value} command_buffers={}",
                    buffers.len()
                ),
            );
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
            released_timestamps: None,
        })
    }
    /// Ordered linking needs completed physical slots before selecting a new
    /// executable. Poll once for the whole issue cut, never once per draw.
    pub(crate) fn retire_for_linking(&mut self) -> Result<(), Error> {
        if !self.pending.is_empty() {
            self.retire()?;
        }
        Ok(())
    }

    pub fn retire(&mut self) -> Result<u64, Error> {
        let completed = self.timeline.completed()?;
        self.release(completed)?;
        Ok(completed)
    }
    fn release(&mut self, value: u64) -> Result<(), Error> {
        let initials = self.texture_consumers.retire(value);
        if !initials.is_empty() {
            self.retirement
                .release("image-initial", initials.len(), initials, || {
                    self.ctx.renderer.device_memory_budget()
                });
        }
        self.timeline.track(self.preparation.0.seeds.retire())?;
        self.probe.retire(value);
        if let Some(clock) = &mut self.timestamps {
            clock.retire(value);
        }
        let count = self.pending.partition_point(|p| p.0 <= value);
        if count != 0 {
            let completed = self
                .pending
                .drain(..count)
                .map(|(_, program)| program.retire_physical())
                .collect::<Vec<_>>();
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
        self.preparation.0.seeds.close();
        unsafe {
            let _queue = self.ctx.renderer.queue_lock();
            if let Err(e) = self.ctx.vk.queue_wait_idle(self.ctx.queue) {
                eprintln!("nvn: queue shutdown: {e:?}")
            }
        }
        self.preparation.0.seeds.release_closed();
    }
}
