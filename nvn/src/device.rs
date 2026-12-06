use crate::{
    Error, Pool, Preparation, Program, Recorder, Recording, Submission, context::Context,
    fault::Faults, map::Maps, retirement::Debt, timeline::Timeline,
};
use ash::vk;
use std::{
    borrow::Cow,
    collections::VecDeque,
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

mod aux_commands {
    //! Private commands never escape their original queue's completion owner.
    use crate::{Error, context::Context};
    use ash::vk;
    use std::sync::Arc;

    pub(super) struct Commands {
        ctx: Arc<Context>,
        pool: vk::CommandPool,
        idle: Vec<vk::CommandBuffer>,
    }

    impl Commands {
        pub(super) fn new(ctx: &Arc<Context>, family: u32) -> Result<Self, Error> {
            let pool = unsafe {
                ctx.vk.create_command_pool(
                    &vk::CommandPoolCreateInfo::default()
                        .queue_family_index(family)
                        .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                    None,
                )
            }?;
            Ok(Self {
                ctx: ctx.clone(),
                pool,
                idle: Vec::new(),
            })
        }

        pub(super) fn record(
            &mut self,
            write: impl FnOnce(vk::CommandBuffer) -> Result<(), Error>,
        ) -> Result<vk::CommandBuffer, Error> {
            let d = &self.ctx.vk;
            let cmd = if let Some(cmd) = self.idle.pop() {
                unsafe { d.reset_command_buffer(cmd, vk::CommandBufferResetFlags::empty()) }?;
                cmd
            } else {
                unsafe {
                    d.allocate_command_buffers(
                        &vk::CommandBufferAllocateInfo::default()
                            .command_pool(self.pool)
                            .level(vk::CommandBufferLevel::PRIMARY)
                            .command_buffer_count(1),
                    )
                }?[0]
            };
            let result = (|| {
                unsafe {
                    d.begin_command_buffer(
                        cmd,
                        &vk::CommandBufferBeginInfo::default()
                            .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                    )?;
                }
                write(cmd)?;
                unsafe { d.end_command_buffer(cmd) }?;
                Ok(cmd)
            })();
            if result.is_err() {
                self.recycle(cmd);
            }
            result
        }

        /// Call only for an unsubmitted recording or a completed physical command.
        pub(super) fn recycle(&mut self, cmd: vk::CommandBuffer) {
            self.idle.push(cmd);
        }
    }

    impl Drop for Commands {
        fn drop(&mut self) {
            unsafe { self.ctx.vk.destroy_command_pool(self.pool, None) };
        }
    }
}
mod host_timestamps {
    //! Retain demand from a real timestamp reader, not visibility from an old
    //! writer. A fresh, exact typed report can release that storage in its batch.
    use crate::{
        PhysicalSlice, Program,
        allocation::{Buffer, Span},
    };
    use std::sync::{Arc, Weak};

    #[derive(Default)]
    pub(super) struct Demand(Vec<(Weak<Buffer>, u64)>);

    impl Demand {
        pub(super) fn observed(&mut self, slice: &PhysicalSlice) {
            let span = &slice.span;
            if span.len != 16 || !slice.has_raw_host_mapping() || self.contains(span) {
                return;
            }
            self.0.retain(|(owner, _)| owner.strong_count() != 0);
            if self.0.len() < 32 {
                self.0.push((Arc::downgrade(&span.buffer), span.offset));
            }
        }

        pub(super) fn destinations<'a>(&self, programs: &'a [Program]) -> Vec<&'a Span> {
            let mut spans: Vec<&Span> = Vec::new();
            if self.0.is_empty() {
                return spans;
            }
            for span in programs.iter().flat_map(Program::timestamp_destinations) {
                if span.len == 16
                    && self.contains(span)
                    && !spans.iter().any(|prior| prior.overlaps(span))
                {
                    spans.push(span);
                }
            }
            spans
        }

        fn contains(&self, span: &Span) -> bool {
            self.0.iter().any(|(allocation, offset)| {
                allocation.as_ptr() == Arc::as_ptr(&span.buffer) && *offset == span.offset
            })
        }
    }
}
mod mapped_uploads;
mod raw_host_release;
pub(crate) use raw_host_release::trace as trace_raw_host_release;
mod submit;
mod texture_lane;
pub(crate) mod texture_producer;

pub struct Device {
    samples: crate::samples::Ledger,
    pub(crate) native_tapes: Arc<crate::program::tapes::Cache>,
    last_tape_budget: Option<Instant>,
    retirement: crate::retirement::Retirement,
    pub(crate) preparation: Preparation,
    pub(crate) page_table: Arc<crate::PageTable>,
    pub(crate) timestamps: Option<crate::timestamp::Clock>,
    pub(crate) report_executor: Option<Arc<crate::timestamp::Engine>>,
    ctx: Arc<Context>,
    timeline: Arc<Timeline>,
    pub(crate) maps: Maps,
    pub(crate) readbacks: crate::readback::Arena,
    faults: Faults,
    batch_timestamps: submit::BatchTimestamps,
    host_points: crate::host_observation::Points,
    pub(crate) predicates: crate::predicate::Admission,
    pub(crate) events: Option<Arc<crate::event::Engine>>,
    host_timestamps: host_timestamps::Demand,
    host_raw_program: Option<Program>,
    host_raw_cut: Option<Submission>,
    submitted: u64,
    deferred_graphics_wait: Option<u64>,
    mapped_uploads: mapped_uploads::MappedUploads,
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
    pub fn local_memory_budget(&self) -> Option<[u64; 2]> {
        self.context().renderer.device_memory_budget()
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
        let page_table = crate::PageTable::new(&ctx)?;
        let preparation = Preparation::new(
            ctx.clone(),
            maps.clone(),
            timeline.clone(),
            page_table.clone(),
        )?;
        let retirement = crate::retirement::Retirement::start()?;
        let native_tapes = Arc::new(crate::program::tapes::Cache::new(
            retirement.tape_capacity.queue.clone(),
        ));
        let _ = ctx.tape_retirement.set(Arc::downgrade(&native_tapes));
        let _ = ctx
            .owner_retirement
            .set(Arc::downgrade(&retirement.progress));
        Ok(Self {
            samples: Default::default(),
            native_tapes,
            last_tape_budget: None,
            retirement,
            preparation,
            page_table,
            timestamps: None,
            report_executor: None,
            faults: Default::default(),
            batch_timestamps: Default::default(),
            host_points: crate::host_observation::Points::new(&ctx),
            predicates: Default::default(),
            events: None,
            host_timestamps: Default::default(),
            host_raw_program: None,
            host_raw_cut: None,
            readbacks: Default::default(),
            ctx,
            timeline,
            maps,
            submitted: 0,
            deferred_graphics_wait: None,
            mapped_uploads: Default::default(),
            pending: VecDeque::new(),
            texture_consumers: Default::default(),
            new_images: Vec::new(),
        })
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
        let host_bda = pool
            .address()
            .checked_add(offset)
            .ok_or(Error::Address(guest))?;
        assert_eq!(
            (guest | offset | size) & 0xFFF,
            0,
            "Device::map requires 4 KiB alignment: guest={guest:#x} offset={offset:#x} size={size:#x}"
        );
        assert_eq!(
            host_bda & 0xFFF,
            0,
            "Device::map requires 4 KiB host BDA alignment: host_bda={host_bda:#x}"
        );
        self.maps.map(guest, pool, offset, size)?;
        if let Err(err) = self.page_table.map(
            guest,
            host_bda,
            size,
            crate::page_table::PTE_READ | crate::page_table::PTE_WRITE,
        ) {
            self.page_table.unmap(guest, size);
            let _ = self.maps.unmap(guest);
            return Err(err);
        }
        Ok(())
    }
    pub fn unmap(&mut self, start: u64) -> Result<(), Error> {
        let end = self.maps.mapping_end(start)?;
        if self.submitted > self.timeline.completed()? {
            self.timeline.wait_value(self.submitted)?;
            self.release(self.submitted)?;
        }
        self.page_table.unmap(start, end - start);
        self.maps.unmap(start)
    }

    pub fn tiny_page_table(
        &self,
        l1_entries: u32,
        mappings: &[(u64, u64, u64, u64)],
    ) -> Result<Arc<crate::PageTable>, Error> {
        self.preparation.tiny_page_table(l1_entries, mappings)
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

    /// Compile an unencoded source that can fuse cleanly into OrderedBatch.
    pub fn compile_linkable(
        &self,
        record: impl FnOnce(&mut Recorder<'_>) -> Result<(), Error>,
    ) -> Result<Program, Error> {
        let mut owned = self.begin_recording();
        self.record(&mut owned, record)?;
        self.preparation.finish_linkable(owned)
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

    /// An idle wait has no new native commands. Keep its original producer
    /// and logical queue predecessor, not a later unrelated graphics tail.
    /// Its memory dependency still reaches the next physical consumer.
    pub fn defer_graphics_wait(
        &mut self,
        producer: &Submission,
        predecessor: Option<&Submission>,
    ) -> Result<Submission, Error> {
        self.validate_wait_owner(producer)?;
        if let Some(prior) = predecessor {
            self.validate_wait_owner(prior)?;
        }
        let exact = predecessor
            .filter(|prior| prior.value > producer.value)
            .unwrap_or(producer);
        if exact.value > self.submitted {
            return Err(Error::Invalid("idle graphics wait producer not accepted"));
        }
        // A pending mapped CPU flush still needs its original transfer and
        // completion. Keep the established wider receipt for that real work.
        let uploads = !self.mapped_uploads.is_empty();
        self.drain_mapped_uploads()?;
        self.timeline.check_alive()?;
        self.faults.status()?;
        let wait = self.deferred_graphics_wait.get_or_insert(0);
        *wait = (*wait).max(producer.value);
        if !uploads {
            return Ok(exact.clone());
        }
        Ok(Submission {
            timeline: self.timeline.clone(),
            value: self.submitted,
            trace_accepted_ns: 0,
            verdict: self.faults.last.clone(),
            released_timestamps: None,
            event_points: None,
            host_points: None,
        })
    }

    pub(crate) fn flush_graphics_wait(&mut self) -> Result<(), Error> {
        if self.deferred_graphics_wait.is_some() || !self.mapped_uploads.is_empty() {
            self.enqueue(Cow::Borrowed(&[]), &[], false, false, Vec::new())?;
        }
        Ok(())
    }

    pub(super) fn queue_wait_info(
        &self,
        s: &Submission,
    ) -> Result<vk::SemaphoreSubmitInfo<'static>, Error> {
        self.validate_wait_owner(s)?;
        Ok(self.graphics_wait_info(s.value))
    }

    fn validate_wait_owner(&self, s: &Submission) -> Result<(), Error> {
        if !Arc::ptr_eq(&self.timeline, &s.timeline) {
            return Err(Error::WrongDevice);
        }
        Ok(())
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
            trace_accepted_ns: 0,
            verdict: Some(last.clone()),
            released_timestamps: None,
            event_points: None,
            host_points: None,
        })
    }
    pub(crate) fn context(&self) -> &Arc<Context> {
        &self.ctx
    }
    /// Ordered linking needs completed physical slots before selecting a new
    /// executable. Poll once for the whole issue cut, never once per draw.
    pub(crate) fn retire_for_linking(&mut self) -> Result<(), Error> {
        if !self.pending.is_empty() {
            self.retire()?;
        }
        let launch_cache = &self.preparation.0.launch_cache;
        if self
            .last_tape_budget
            .is_none_or(|at| at.elapsed() >= Duration::from_millis(500))
        {
            self.last_tape_budget = Some(Instant::now());
            let (local, host) = self.ctx.renderer.runtime_memory_capacity();
            self.native_tapes
                .refresh(local, host.map(|sample| sample.available_bytes))?;
            launch_cache.refresh_host_budget(host);
        }
        // Sampling headroom and working down the resulting debt are
        // independent. Each existing issue cut can retire one bounded batch
        // and offload its Vulkan drops to the background reclaim worker.
        let retired = launch_cache.trim_host_budget();
        if !retired.is_empty() {
            let count = retired.len();
            self.retirement
                .release("launch-cache-trim", count, 0, Debt::new(count, 0), retired);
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
            let count = initials.len();
            self.retirement
                .release("image-initial", count, value, Debt::new(count, 0), initials);
        }
        self.timeline.track(self.preparation.0.seeds.retire())?;
        if let Some(clock) = &mut self.timestamps {
            clock.retire(value);
        }
        let count = self.pending.partition_point(|p| p.0 <= value);
        if count != 0 {
            use platform::frame_trace as trace;
            trace::event(
                "nvn_graphics_transfer_retirement",
                format_args!(
                    "completed={value} physical_owners={count} timeline={}",
                    self.timeline.trace_id
                ),
            );
            let begin = trace::event_enabled("nvn_retirement").then(trace::now_ns);
            let mut returns = crate::program::tapes::Returns::default();
            let timeline = self.timeline.trace_id;
            let completed = self
                .pending
                .drain(..count)
                .map(|(receipt, program)| {
                    program.retire_physical((timeline, receipt), value, &mut returns)
                })
                .collect::<Vec<_>>();
            let detached = begin.map(|_| trace::now_ns());
            let discarded = returns.publish();
            if let Some((begin, detached)) = begin.zip(detached) {
                trace::event(
                    "nvn_retirement",
                    format_args!(
                        "kind=physical-prepare route=issuer programs={count} completed={value} detached_ns={detached} begin_ns={begin} end_ns={} discarded_tapes={} tape_bytes={}",
                        trace::now_ns(),
                        discarded.owners,
                        discarded.tape_bytes,
                    ),
                );
            }
            let debt = Debt::new(count + discarded.owners, discarded.tape_bytes);
            self.retirement
                .release("physical", count, value, debt, (discarded, completed));
        }
        self.host_points.retire(value);
        self.batch_timestamps.retire(value);
        self.timeline.track(self.faults.retire(value))
    }

    /// Relinquish issued host list owners. Physical submissions have their
    /// own references and remain pending until the device completes them.
    pub fn release_issue_owners(&self, programs: usize, owners: impl Send + 'static) {
        self.retirement
            .release("issued", programs, 0, Debt::new(programs, 0), owners);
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
        if let Err(error) = self.drain_mapped_uploads() {
            eprintln!("nvn: mapped upload shutdown: {error:?}");
        }
        self.preparation.0.seeds.close();
        unsafe {
            let _queue = self.ctx.renderer.queue_lock();
            if let Err(e) = self.ctx.vk.queue_wait_idle(self.ctx.queue) {
                eprintln!("nvn: queue shutdown: {e:?}")
            }
        }
        self.preparation.0.seeds.release_closed();
        self.ctx.gpl.log_stats();
        crate::publication::release_thread_local();
    }
}
