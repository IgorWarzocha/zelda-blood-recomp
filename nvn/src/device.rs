use crate::{
    Error, PhysicalSlice, Pool, Preparation, Submission,
    context::Context,
    direct::{DirectRecorder, submitter::DirectSubmitter},
    map::Maps,
    timeline::{Timeline, VerdictSlot},
};
use ash::vk;
use std::sync::Arc;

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

pub(crate) mod texture_lane;
pub(crate) mod texture_producer;

pub struct Device {
    pub(crate) preparation: Preparation,
    pub(crate) page_table: Arc<crate::PageTable>,
    pub(crate) report_executor: Option<Arc<crate::timestamp::Engine>>,
    ctx: Arc<Context>,
    timeline: Arc<Timeline>,
    pub(crate) maps: Maps,
    pub(crate) readbacks: crate::readback::Arena,
    submitter: DirectSubmitter,
}

impl Device {
    pub fn direct_sideband(&self, sampler: bool, base: u32, bytes: u64) -> Result<u64, Error> {
        self.preparation.direct_sideband(sampler, base, bytes)
    }

    pub fn direct_sideband_write(
        &self,
        sampler: bool,
        base: u32,
        offset: u64,
        bytes: &[u8],
    ) -> Result<(), Error> {
        self.preparation
            .direct_sideband_write(sampler, base, offset, bytes)
    }

    pub fn place_direct_image(
        &self,
        index: u32,
        view: &crate::TextureView,
        storage: bool,
    ) -> Result<(), Error> {
        self.preparation.place_direct_image(index, view, storage)
    }

    pub fn clear_direct_image(&self, index: u32) -> Result<(), Error> {
        self.preparation.clear_direct_image(index)
    }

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
        let submitter = DirectSubmitter::new(ctx.clone(), timeline.clone())?;
        Ok(Self {
            preparation,
            page_table,
            report_executor: None,
            ctx,
            timeline,
            maps,
            readbacks: Default::default(),
            submitter,
        })
    }

    pub(crate) fn has_timestamp_clock(&self) -> bool {
        self.submitter.clock.is_some()
    }

    pub(crate) fn install_timestamp_clock(&mut self, clock: crate::timestamp::Clock) {
        self.submitter.install_timestamp_clock(clock);
    }

    pub(crate) fn report_engine(&mut self) -> Result<Arc<crate::timestamp::Engine>, Error> {
        if let Some(engine) = &self.report_executor {
            return Ok(engine.clone());
        }
        let engine = Arc::new(crate::timestamp::Engine::new(self.context())?);
        self.report_executor = Some(engine.clone());
        Ok(engine)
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
        self.submitter.wait_idle(&self.preparation)?;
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

    /// Record commands directly into the current primary command buffer without flushing.
    pub fn record_direct<T>(
        &mut self,
        f: impl FnOnce(&mut DirectRecorder<'_>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.submitter.record_raw(&self.preparation, f)
    }

    /// Record commands directly while also passing `&Preparation` for lazy view/slice preparation.
    pub fn prep_and_record<T>(
        &mut self,
        f: impl FnOnce(&Preparation, &mut DirectRecorder<'_>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let prep = &self.preparation;
        self.submitter.record_raw(prep, |rec| f(prep, rec))
    }

    /// Record commands with predicate comparison admission access.
    pub fn record_with_predicate<T>(
        &mut self,
        f: impl FnOnce(&mut DirectRecorder<'_>, &mut crate::predicate::Admission) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.submitter.with_recorder(&self.preparation, f)
    }

    /// Flush open primary command buffer (or empty wait batch) to `vkQueueSubmit2` and return receipt.
    pub fn flush_direct(&mut self) -> Result<Submission, Error> {
        if let Some(sub) = self.submitter.flush(&self.preparation)? {
            return Ok(sub);
        }
        self.submitter.submit_empty_wait()
    }

    /// Flush only if there are pending recorded commands or waits; returns None when idle.
    pub fn flush_direct_if_pending(&mut self) -> Result<Option<Submission>, Error> {
        self.submitter.flush(&self.preparation)
    }

    pub fn open_draws(&self) -> u32 {
        self.submitter.open_draws()
    }

    pub fn open_dispatches(&self) -> u32 {
        self.submitter.open_dispatches()
    }

    pub fn in_rp(&self) -> bool {
        self.submitter.in_rp()
    }

    pub fn gpu_idle(&mut self) -> Result<bool, Error> {
        self.submitter.gpu_idle()
    }

    pub(crate) fn clear_physical_immediate(
        &mut self,
        dst: &PhysicalSlice,
        word: u32,
    ) -> Result<(), Error> {
        self.record_direct(|r| r.clear_physical(dst, word))?;
        let _ = self.flush_direct()?;
        Ok(())
    }

    pub fn import_surface(
        &mut self,
        source: u64,
        width: u32,
        height: u32,
        format: crate::ColourFormat,
    ) -> Result<(crate::Surface, Submission), Error> {
        let surface = crate::surface::Image::new(&self.ctx, width, height, format)?;
        let size = u64::from(width) * u64::from(height) * 4;
        let src = self.binding(source, size)?;
        self.record_direct(|r| {
            r.init_surface_from_guest(&surface, &src.span);
            Ok(())
        })?;
        let done = self.flush_direct()?;
        Ok((surface, done))
    }

    pub fn queue_wait(&mut self, s: &Submission) -> Result<Submission, Error> {
        if !Arc::ptr_eq(&self.timeline, &s.timeline) {
            return Err(Error::WrongDevice);
        }
        self.submitter.add_wait(
            self.timeline.semaphore,
            s.value,
            vk::PipelineStageFlags2::ALL_COMMANDS,
        );
        self.submitter.submit_empty_wait()
    }

    pub fn defer_graphics_wait(&mut self, producer: &Submission) -> Result<(), Error> {
        if !Arc::ptr_eq(&self.timeline, &producer.timeline) {
            return Err(Error::WrongDevice);
        }
        self.submitter.add_wait(
            self.timeline.semaphore,
            producer.value,
            vk::PipelineStageFlags2::ALL_COMMANDS,
        );
        Ok(())
    }

    pub(crate) fn acquire_present_seed(&mut self, surface: &crate::Surface) -> Result<(), Error> {
        self.submitter.acquire_seed(&self.preparation, surface)
    }

    pub(crate) fn after_external_copy(&mut self) -> Result<Submission, Error> {
        self.submitter.submit_empty_wait()
    }

    pub fn present_fault_dependency(&self) -> Option<Submission> {
        let last = self.submitter.last_verdict()?;
        Some(Submission {
            timeline: self.timeline.clone(),
            value: last.value,
            trace_accepted_ns: 0,
            verdict: Some(VerdictSlot::Ready(last)),
        })
    }

    pub(crate) fn context(&self) -> &Arc<Context> {
        &self.ctx
    }

    pub fn retire(&mut self) -> Result<u64, Error> {
        self.submitter.retire_nonblocking()
    }

    pub fn wait(&mut self, s: &Submission) -> Result<(), Error> {
        if !Arc::ptr_eq(&self.timeline, &s.timeline) {
            return Err(Error::WrongDevice);
        }
        let _ = self.submitter.wait_submission(s.value, u64::MAX)?;
        Ok(())
    }

    pub fn read(&mut self, guest: u64, size: u64) -> Result<Vec<u8>, Error> {
        if size == 0 {
            return Ok(Vec::new());
        }
        self.begin_read(guest, size)?.finish()
    }

    pub fn write(&mut self, guest: u64, bytes: &[u8]) -> Result<Submission, Error> {
        let dst = self.binding(guest, bytes.len() as u64)?;
        self.record_direct(|r| r.upload_physical(&dst, bytes))?;
        self.flush_direct()
    }

    pub fn begin_read(&mut self, guest: u64, size: u64) -> Result<crate::Readback, Error> {
        self.begin_read_ranges(&[(guest, size)])
    }

    pub fn begin_read_ranges(&mut self, ranges: &[(u64, u64)]) -> Result<crate::Readback, Error> {
        let slices: Vec<PhysicalSlice> = ranges
            .iter()
            .filter(|(_, size)| *size != 0)
            .map(|&(source, n)| self.binding(source, n))
            .collect::<Result<Vec<_>, _>>()?;
        self.begin_read_physical_ranges(&slices)
    }
}

impl std::ops::Deref for Device {
    type Target = Preparation;

    fn deref(&self) -> &Self::Target {
        &self.preparation
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = self.submitter.wait_idle(&self.preparation);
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
