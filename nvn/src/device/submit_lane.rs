//! Dedicated ordered Vulkan submitter (`nvn-submit` thread).
//!
//! `Device` (owned by `nvn-queue-progr` under `owners.gpu`) synchronously
//! reserves monotonic timeline values, validates logical inputs, publishes
//! surface writer stamps, and hands physical recording drain + Vulkan CB
//! compilation + `vkQueueSubmit2` + physical retirement to `SubmitWorker` over
//! a single FIFO channel. Every graphics-queue operation either runs on this
//! channel or drains it first so Vulkan queue submission order is identical to
//! guest order.
use super::{
    BatchTimestamps, Device, MappedUploads,
    submit::{event_points::Cuts, waits::Waits},
    texture_lane::{AcquirePlan, Consumers},
    trace_raw_host_release,
};
use crate::{
    Error, PhysicalSlice, Program, Recorder, Submission, Surface,
    context::Context,
    fault::{Faults, Snapshot},
    map::Maps,
    preparation::Preparation,
    program::{BatchRecording, LinkedBatch},
    retirement::{Debt, Progress as RetirementProgress, release_on},
    samples::Ledger as SampleLedger,
    timeline::{HostPointsSlot, Timeline, VerdictSlot},
    timestamp::Clock,
};
use ash::vk;
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet, VecDeque},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};

pub(in crate::device) struct SubmitLane {
    tx: mpsc::Sender<Command>,
    in_flight: Arc<AtomicUsize>,
    last_verdict: Arc<Mutex<Option<Arc<Snapshot>>>>,
    worker: Option<JoinHandle<()>>,
}

pub(in crate::device) enum BatchSource {
    /// Already-finished programs (from `LinkedBatch`, `Device::submit*`, etc.).
    Linked {
        programs: Vec<Program>,
        waits: Vec<(usize, Submission)>,
        tail_host_raw_released: bool,
    },
    /// Deferred `BatchRecording`: `nvn-submit` drains `ordered_encoding` jobs
    /// and compiles deferred query/timestamp flushes off `nvn-queue-progr`.
    Recording {
        recording: BatchRecording,
        leading_seed: Option<Program>,
    },
}

pub(in crate::device) struct BatchJob {
    pub source: BatchSource,
    pub producer: Option<Submission>,
    pub raw: Vec<PhysicalSlice>,
    pub blocked: usize,
    pub new_images: Vec<std::sync::Weak<crate::surface::Image>>,
    pub mapped_uploads: MappedUploads,
    pub deferred_graphics_wait: Option<u64>,
    pub released_timestamps: Option<Arc<[u64]>>,
    pub release_ranges: usize,
    pub needs_host_import_release: bool,
    pub reserved_tail: u64,
    pub verdict_slot: Arc<OnceLock<Option<Arc<Snapshot>>>>,
    pub host_points_slot: Arc<OnceLock<Arc<[Arc<crate::host_observation::Point>]>>>,
}

pub(in crate::device) struct EnqueueJob {
    pub waits: Vec<(usize, vk::SemaphoreSubmitInfo<'static>)>,
    pub mapped_uploads: MappedUploads,
    pub deferred_graphics_wait: Option<u64>,
    pub reserved_tail: u64,
    pub verdict_slot: Arc<OnceLock<Option<Arc<Snapshot>>>>,
}

enum Command {
    Batch(BatchJob),
    Enqueue(EnqueueJob),
    InstallTimestampClock(Clock),
    AcquirePresentSeed {
        surface: Surface,
        reserved_tail: u64,
        verdict_slot: Arc<OnceLock<Option<Arc<Snapshot>>>>,
        reply: mpsc::SyncSender<Result<(), Error>>,
    },
    Retire {
        reply: Option<mpsc::SyncSender<Result<u64, Error>>>,
    },
    ReleaseThrough {
        value: u64,
        reply: mpsc::SyncSender<Result<(), Error>>,
    },
    Flush {
        reply: mpsc::SyncSender<Result<(), Error>>,
    },
    Shutdown,
}

impl SubmitLane {
    pub(in crate::device) fn start(
        ctx: Arc<Context>,
        timeline: Arc<Timeline>,
        maps: Maps,
        preparation: Preparation,
        retirement: Arc<RetirementProgress>,
    ) -> Result<Self, Error> {
        let (tx, rx) = mpsc::channel();
        let in_flight = Arc::new(AtomicUsize::new(0));
        let last_verdict = Arc::new(Mutex::new(None));
        let worker_in_flight = in_flight.clone();
        let worker_verdict = last_verdict.clone();
        let worker = thread::Builder::new()
            .name("nvn-submit".into())
            .spawn(move || {
                let mut state = SubmitWorker {
                    ctx: ctx.clone(),
                    timeline,
                    maps,
                    preparation,
                    retirement,
                    samples: SampleLedger::default(),
                    faults: Faults::default(),
                    batch_timestamps: BatchTimestamps::default(),
                    pending_pass_timings: None,
                    host_points: crate::host_observation::Points::new(&ctx),
                    timestamps: None,
                    host_raw_program: None,
                    submitted: 0,
                    pending: VecDeque::new(),
                    texture_consumers: Consumers::default(),
                    last_verdict: worker_verdict,
                };
                state.run(rx, &worker_in_flight);
            })
            .map_err(|error| Error::Loader(format!("spawn nvn-submit thread: {error}")))?;
        Ok(Self {
            tx,
            in_flight,
            last_verdict,
            worker: Some(worker),
        })
    }

    pub(in crate::device) fn in_flight(&self) -> usize {
        self.in_flight.load(Ordering::Acquire)
    }

    pub(in crate::device) fn last_verdict(&self) -> Option<Arc<Snapshot>> {
        self.last_verdict.lock().unwrap().clone()
    }

    pub(in crate::device) fn send_batch(&self, job: BatchJob) -> Result<(), Error> {
        self.in_flight.fetch_add(1, Ordering::AcqRel);
        if self.tx.send(Command::Batch(job)).is_err() {
            self.in_flight.fetch_sub(1, Ordering::AcqRel);
            return Err(Error::Invalid("nvn-submit thread stopped"));
        }
        Ok(())
    }

    pub(in crate::device) fn send_enqueue(&self, job: EnqueueJob) -> Result<(), Error> {
        self.in_flight.fetch_add(1, Ordering::AcqRel);
        if self.tx.send(Command::Enqueue(job)).is_err() {
            self.in_flight.fetch_sub(1, Ordering::AcqRel);
            return Err(Error::Invalid("nvn-submit thread stopped"));
        }
        Ok(())
    }

    pub(in crate::device) fn install_timestamp_clock(&self, clock: Clock) -> Result<(), Error> {
        self.tx
            .send(Command::InstallTimestampClock(clock))
            .map_err(|_| Error::Invalid("nvn-submit thread stopped"))
    }

    pub(in crate::device) fn acquire_present_seed(
        &self,
        surface: Surface,
        reserved_tail: u64,
        verdict_slot: Arc<OnceLock<Option<Arc<Snapshot>>>>,
    ) -> Result<(), Error> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(Command::AcquirePresentSeed {
                surface,
                reserved_tail,
                verdict_slot,
                reply,
            })
            .map_err(|_| Error::Invalid("nvn-submit thread stopped"))?;
        rx.recv()
            .map_err(|_| Error::Invalid("nvn-submit thread stopped"))?
    }

    pub(in crate::device) fn retire_async(&self) {
        let _ = self.tx.send(Command::Retire { reply: None });
    }

    pub(in crate::device) fn retire_sync(&self) -> Result<u64, Error> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(Command::Retire { reply: Some(reply) })
            .map_err(|_| Error::Invalid("nvn-submit thread stopped"))?;
        rx.recv()
            .map_err(|_| Error::Invalid("nvn-submit thread stopped"))?
    }

    pub(in crate::device) fn release_through(&self, value: u64) -> Result<(), Error> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(Command::ReleaseThrough { value, reply })
            .map_err(|_| Error::Invalid("nvn-submit thread stopped"))?;
        rx.recv()
            .map_err(|_| Error::Invalid("nvn-submit thread stopped"))?
    }

    pub(in crate::device) fn flush(&self) -> Result<(), Error> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(Command::Flush { reply })
            .map_err(|_| Error::Invalid("nvn-submit thread stopped"))?;
        rx.recv()
            .map_err(|_| Error::Invalid("nvn-submit thread stopped"))?
    }

    pub(in crate::device) fn shutdown(&mut self) {
        let _ = self.tx.send(Command::Shutdown);
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            eprintln!("nvn: submit worker thread panicked at shutdown");
        }
    }
}

impl Drop for SubmitLane {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub(in crate::device) struct SubmitWorker {
    pub(in crate::device) ctx: Arc<Context>,
    pub(in crate::device) timeline: Arc<Timeline>,
    pub(in crate::device) maps: Maps,
    pub(in crate::device) preparation: Preparation,
    retirement: Arc<RetirementProgress>,
    samples: SampleLedger,
    pub(in crate::device) faults: Faults,
    batch_timestamps: BatchTimestamps,
    pending_pass_timings: Option<Vec<Arc<crate::program::pass_timing::PassTimings>>>,
    pub(in crate::device) host_points: crate::host_observation::Points,
    timestamps: Option<Clock>,
    host_raw_program: Option<Program>,
    pub(in crate::device) submitted: u64,
    pending: VecDeque<(u64, Program)>,
    texture_consumers: Consumers,
    last_verdict: Arc<Mutex<Option<Arc<Snapshot>>>>,
}

impl SubmitWorker {
    fn run(&mut self, rx: mpsc::Receiver<Command>, in_flight: &AtomicUsize) {
        while let Ok(cmd) = rx.recv() {
            match cmd {
                Command::Batch(job) => {
                    let result = self.execute_batch(job);
                    in_flight.fetch_sub(1, Ordering::AcqRel);
                    if let Err(error) = result {
                        self.timeline.record_submit_error(error);
                    }
                }
                Command::Enqueue(job) => {
                    let result = self.execute_enqueue(job);
                    in_flight.fetch_sub(1, Ordering::AcqRel);
                    if let Err(error) = result {
                        self.timeline.record_submit_error(error);
                    }
                }
                Command::InstallTimestampClock(clock) => {
                    self.timestamps = Some(clock);
                }
                Command::AcquirePresentSeed {
                    surface,
                    reserved_tail,
                    verdict_slot,
                    reply,
                } => {
                    let result =
                        self.execute_acquire_present_seed(&surface, reserved_tail, verdict_slot);
                    if let Err(error) = &result {
                        self.timeline.record_submit_error(error.clone());
                    }
                    let _ = reply.send(result);
                }
                Command::Retire { reply } => {
                    let result = self.retire();
                    if let Some(reply) = reply {
                        let _ = reply.send(result);
                    } else if let Err(error) = result {
                        self.timeline.record_submit_error(error);
                    }
                }
                Command::ReleaseThrough { value, reply } => {
                    let result = self.release(value);
                    let _ = reply.send(result);
                }
                Command::Flush { reply } => {
                    let result = self.timeline.check_alive();
                    let _ = reply.send(result);
                }
                Command::Shutdown => break,
            }
        }
    }

    pub(in crate::device) fn compile(
        &self,
        record: impl FnOnce(&mut Recorder<'_>) -> Result<(), Error>,
    ) -> Result<Program, Error> {
        let mut owned = self.preparation.begin_recording();
        self.preparation
            .record_mapped(&mut owned, Some(&self.maps), record)?;
        self.preparation.finish(owned)
    }

    fn raw_host_release(&mut self) -> Result<(Program, bool), Error> {
        if let Some(program) = &self.host_raw_program {
            return Ok((program.clone(), false));
        }
        let program = self.compile(|r| {
            r.ops.push(crate::commands::Op::HostRaw(Box::default()));
            Ok(())
        })?;
        self.host_raw_program = Some(program.clone());
        Ok((program, true))
    }

    fn graphics_wait_info(&self, value: u64) -> vk::SemaphoreSubmitInfo<'static> {
        vk::SemaphoreSubmitInfo::default()
            .semaphore(self.timeline.semaphore)
            .value(value)
            .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
    }

    fn execute_batch(&mut self, job: BatchJob) -> Result<(), Error> {
        let _span = platform::frame_trace::Span::begin(
            "nvn_submit_worker_batch",
            format_args!("batch={}", job.reserved_tail),
        );
        self.timeline.check_alive()?;
        let (lists, interior_waits, tail_host_raw_released) = match job.source {
            BatchSource::Linked {
                programs,
                waits,
                tail_host_raw_released,
            } => (programs, waits, tail_host_raw_released),
            BatchSource::Recording {
                recording,
                leading_seed,
            } => {
                let LinkedBatch {
                    mut programs,
                    mut waits,
                    tail_host_raw_released,
                } = recording.finish()?;
                let tail_released = tail_host_raw_released && !programs.is_empty();
                if let Some(seed) = leading_seed {
                    programs.insert(0, seed);
                    for (index, _) in &mut waits {
                        *index += 1;
                    }
                }
                (programs, waits, tail_released)
            }
        };
        if lists.is_empty() {
            return Err(Error::Invalid("empty submission"));
        }
        let nominated = job
            .raw
            .get(..job.blocked)
            .ok_or(Error::Invalid("blocked host release prefix"))?;
        let mut waits = Waits::new_with_limit(
            &self.timeline,
            self.submitted,
            lists.len(),
            job.producer.as_ref(),
            &interior_waits,
        )?;
        let mut shaders = false;
        let mut timestamps = false;
        let mut scene = false;
        let mut exclusive = HashSet::new();
        let mut completed = None;
        for p in &lists {
            if !Arc::ptr_eq(&p.0.ctx, &self.ctx) {
                return Err(Error::WrongDevice);
            }
            p.0.validate(&self.maps)?;
            if !p.0.uploads_ready()? {
                return Err(Error::Invalid("issuing uninitialized native shader data"));
            }
            let encoding = p.0.encoding()?;
            if let Some(prior) = encoding.generated_use() {
                for command in encoding.generated_commands() {
                    if !exclusive.insert(command) {
                        return Err(Error::Invalid(
                            "duplicate generated command buffer in submission",
                        ));
                    }
                }
                if prior != 0 {
                    let progress = match completed {
                        Some(value) => value,
                        None => {
                            let value = self.timeline.completed()?;
                            completed = Some(value);
                            value
                        }
                    };
                    if prior > progress {
                        return Err(Error::Invalid(
                            "generated command buffer is still executing",
                        ));
                    }
                }
            }
            if let Some(prior) = encoding.pending_host_query_reset() {
                if prior != 0 {
                    let progress = match completed {
                        Some(value) => value,
                        None => {
                            let value = self.timeline.completed()?;
                            completed = Some(value);
                            value
                        }
                    };
                    if prior > progress {
                        self.timeline.wait_value(prior)?;
                        completed = Some(prior);
                    }
                }
                encoding.retire_host_reset_queries(u64::MAX);
            }
            if let Some(prior) = encoding.pending_pass_timing_use() {
                if prior < job.reserved_tail {
                    let progress = match completed {
                        Some(value) => value,
                        None => {
                            let value = self.timeline.completed()?;
                            completed = Some(value);
                            value
                        }
                    };
                    if prior > progress {
                        self.timeline.wait_value(prior)?;
                        completed = Some(prior);
                    }
                    self.batch_timestamps.retire(completed.unwrap());
                }
            }
            shaders |= encoding.has_shaders;
            timestamps |= encoding.has_timestamps();
            scene |= encoding.has_scene();
        }
        let init = if job.new_images.is_empty() {
            None
        } else {
            let images: Vec<_> = job
                .new_images
                .iter()
                .filter_map(std::sync::Weak::upgrade)
                .collect();
            if images.is_empty() {
                None
            } else {
                Some(self.compile(|r| {
                    r.ops.extend(
                        images
                            .into_iter()
                            .map(|img| crate::commands::Op::InitializeImage(Surface(img))),
                    );
                    Ok(())
                })?)
            }
        };
        let (host_visibility, release_recorded) = if (job.release_ranges != 0
            && !tail_host_raw_released)
            || job.needs_host_import_release
        {
            let (program, recorded) = self.raw_host_release()?;
            (Some(program), recorded)
        } else {
            (None, false)
        };
        waits.remap(|index| {
            if index == 0 {
                0
            } else {
                index + usize::from(init.is_some())
            }
        });
        let samples = self.samples.prepare_with(
            &self.preparation,
            &self.maps,
            init.iter()
                .chain(lists.iter())
                .chain(host_visibility.iter()),
            waits.positions(),
        )?;
        let event_count = samples
            .programs
            .iter()
            .filter(|program| program.event_signal_address().is_some())
            .count();
        let observation_programs = samples.programs.len() - usize::from(host_visibility.is_some());
        let host_points = self.prepare_host_points(
            &samples.programs[..observation_programs],
            nominated,
            job.reserved_tail,
            job.new_images.is_empty(),
        )?;
        let point_count = event_count
            + host_points
                .iter()
                .filter(|point| point.needs_timeline())
                .count();
        let mut buffers = Vec::with_capacity(samples.programs.len());
        let mut seed_groups = Vec::new();
        let mut event_cuts = Cuts::default();
        {
            let mut position = waits.positions();
            let mut next_point = host_points.iter().peekable();
            for (index, program) in samples.programs.iter().enumerate() {
                let before = buffers.len();
                position(index, before);
                let encoding = program.0.encoding()?;
                if !encoding.seed_images.is_empty() {
                    seed_groups.push((before, encoding.seed_images.as_slice()));
                }
                event_cuts.begin_program(encoding.has_shaders);
                for (command_index, command) in encoding.commands().enumerate() {
                    buffers.push(vk::CommandBufferSubmitInfo::default().command_buffer(command));
                    if command_index + 1 == encoding.command_count()
                        && let Some(address) = program.event_signal_address()
                    {
                        event_cuts.record_event(address, buffers.len());
                    }
                    if let Some(point) = next_point.next_if(|point| {
                        point.after == index + 1 && point.after_command == command_index + 1
                    }) {
                        buffers.push(
                            vk::CommandBufferSubmitInfo::default().command_buffer(point.command()),
                        );
                        if point.needs_timeline() {
                            event_cuts.record_host(point.clone(), buffers.len());
                        }
                    }
                }
                if host_visibility.is_some() && index + 1 == samples.programs.len() {
                    event_cuts.set_trailing_aux(buffers.len() - before);
                }
            }
            if next_point.next().is_some() || event_cuts.len() != point_count {
                return Err(Error::Invalid("producer point lost its original position"));
            }
            let end = samples.programs.len();
            position(end, buffers.len());
        }
        let host_point_commands = host_points.len();
        let program_commands = buffers.len() - host_point_commands;
        if scene {
            for program in &lists {
                program.0.encoding()?.claim_scene()?;
            }
        }
        let programs = samples.programs.len();
        let mut diagnostics = Vec::new();
        if self.preparation.0.fault.tracing() {
            for program in &samples.programs {
                program.submission_diagnostics(&mut diagnostics);
            }
        }
        let seed_acquire = self.seed_acquires(seed_groups.into_iter())?;
        let waits = waits.into_inner();
        let wait_positions = waits.len();
        let host_points: Arc<[_]> = host_points.into();
        if !host_points.is_empty() {
            let _ = job.host_points_slot.set(host_points.clone());
        }
        let value = job.reserved_tail;
        if crate::program::pass_timing::enabled() {
            let timings: Vec<_> = samples
                .programs
                .iter()
                .filter_map(|p| p.0.encoding().ok()?.pass_timing.clone())
                .collect();
            self.pending_pass_timings = (!timings.is_empty()).then_some(timings);
        }
        let result = self.enqueue_seed_consumer(
            buffers,
            seed_acquire,
            event_cuts,
            waits,
            shaders,
            timestamps,
            diagnostics,
            job.mapped_uploads,
            job.deferred_graphics_wait,
            value,
            &job.verdict_slot,
        );
        self.pending_pass_timings = None;
        let trace_accepted_ns = match result {
            Ok(ns) => ns,
            Err(error) => {
                if matches!(error, Error::Vulkan(vk::Result::ERROR_DEVICE_LOST)) {
                    self.host_points.retain(u64::MAX, host_points);
                    self.pending
                        .extend(samples.programs.into_iter().map(|p| (u64::MAX, p)));
                }
                return Err(error);
            }
        };
        if !host_points.is_empty() {
            for point in host_points.iter() {
                platform::frame_trace::event(
                    "nvn_host_point_accepted",
                    format_args!(
                        "batch={value} after_program={} after_command={} suffix_programs={} suffix_commands={} report_bytes={} timeline_point={}",
                        point.after,
                        point.after_command,
                        observation_programs - point.after,
                        point.suffix_commands,
                        point.report_bytes,
                        point.needs_timeline(),
                    ),
                );
            }
            self.host_points.retain(value, host_points);
        }
        if job.release_ranges != 0 {
            trace_raw_host_release(value, job.release_ranges, release_recorded);
        }
        if let Some(producer) = &job.producer {
            platform::frame_trace::event(
                "nvn_wait_with_body",
                format_args!("producer={} batch={value}", producer.value()),
            );
        }
        if !interior_waits.is_empty() {
            platform::frame_trace::event(
                "nvn_graphics_wait_cut",
                format_args!(
                    "batch={value} original_edges={} accepted_positions={wait_positions}",
                    interior_waits.len()
                ),
            );
        }
        super::submit::imports_accepted(&self.ctx, value, &samples.programs);
        platform::frame_trace::event(
            "nvn_command_chain_submit",
            format_args!(
                "batch={value} original_programs={} issued_programs={programs} program_commands={program_commands} generated_commands={} probe_commands=0 host_point_commands={host_point_commands} timeline={} accepted_ns={trace_accepted_ns}",
                lists.len(),
                exclusive.len(),
                self.timeline.trace_id,
            ),
        );
        if platform::frame_trace::active() {
            let mut work = crate::program::WorkSummary::default();
            for p in &samples.programs {
                if let Ok(enc) = p.0.encoding() {
                    work.add(&enc.work);
                }
            }
            platform::frame_trace::event(
                "nvn_recorded_work",
                format_args!(
                    "batch={value} rp={} rp_cont={} cuts={} cut_target={} cut_img={} cut_buf={} cut_query={} cut_cmd={} cut_fin={} queries={} q_flushes={} q_reports={} q_ts={} q_resets={} r_disp={} wait_copies={} q_vals={} entry_bar={} buf_bar={} dep_bar={} img_rel={} native_cold={} native_reused={}",
                    work.rendering_instances,
                    work.rendering_continued,
                    work.rendering_cuts,
                    work.cut_target,
                    work.cut_image_dep,
                    work.cut_buffer_dep,
                    work.cut_query,
                    work.cut_command,
                    work.cut_finish,
                    work.sample_queries,
                    work.query_flushes,
                    work.sample_reports,
                    work.timestamps,
                    work.sample_resets,
                    work.report_dispatches,
                    work.wait_copies,
                    work.query_values,
                    work.entry_barriers,
                    work.buffer_barriers,
                    work.dep_barriers,
                    work.image_releases,
                    work.native_cold,
                    work.native_reused,
                ),
            );
            platform::frame_trace::event(
                "nvn_recorded_work_detail",
                format_args!(
                    "batch={value} cmd_cmp={} cmd_gate={} cmd_disp={} cmd_buf={} cmd_img={} cmd_bar={} cmd_isl={} cmd_obs={} cmd_oth={} q_cmp={} q_gate={} q_draw={} q_disp={} q_xfer={} q_op={} q_obs={} q_bar={} q_fin={} d_guest={} d_prim={} d_frag={} d_ind={} d_cache={} d_def={} d_end={} d_tiled={} d_tflush={} d_ro={} sp_skip={} sp_bin={} sp_prec={} c_disp={} c_ind={} c_tile={} c_astc={} c_copy={} c_clear={} c_scene={}",
                    work.cmd_cuts[0],
                    work.cmd_cuts[1],
                    work.cmd_cuts[2],
                    work.cmd_cuts[3],
                    work.cmd_cuts[4],
                    work.cmd_cuts[5],
                    work.cmd_cuts[6] + work.cmd_cuts[7],
                    work.cmd_cuts[8],
                    work.cmd_cuts[9],
                    work.query_causes[0],
                    work.query_causes[1],
                    work.query_causes[2],
                    work.query_causes[3],
                    work.query_causes[4],
                    work.query_causes[5],
                    work.query_causes[6],
                    work.query_causes[7],
                    work.query_causes[8],
                    work.dep_detail[0],
                    work.dep_detail[1],
                    work.dep_detail[2],
                    work.dep_detail[3],
                    work.dep_detail[4],
                    work.dep_detail[5],
                    work.dep_detail[7],
                    work.dep_detail[9],
                    work.dep_detail[10],
                    work.dep_detail[11],
                    work.sample_policies[0],
                    work.sample_policies[1],
                    work.sample_policies[2],
                    work.op_work[0],
                    work.op_work[1],
                    work.op_work[2],
                    work.op_work[3],
                    work.op_work[4],
                    work.op_work[5],
                    work.op_work[6],
                ),
            );
            if (work.op_work[0] + work.op_work[1]) > 0
                && platform::frame_trace::event_enabled("nvn_compute_batch")
            {
                let mut desc = String::new();
                for p in &samples.programs {
                    p.append_compute_trace(&mut desc);
                }
                if !desc.is_empty() {
                    platform::frame_trace::event(
                        "nvn_compute_batch",
                        format_args!("batch={value} dispatches={desc}"),
                    );
                }
            }
        }
        self.pending
            .extend(self.samples.accept(samples).into_iter().map(|p| (value, p)));
        let receipt = Submission {
            timeline: self.timeline.clone(),
            value,
            trace_accepted_ns,
            verdict: Some(VerdictSlot::Deferred(job.verdict_slot)),
            released_timestamps: job.released_timestamps,
            host_points: Some(HostPointsSlot(job.host_points_slot)),
            event_points: None,
        };
        for (index, p) in lists.iter().enumerate() {
            p.0.encoding().unwrap().accepted(&receipt, index);
        }
        self.ctx
            .work
            .programs
            .fetch_add(programs as u64, Ordering::Relaxed);
        Ok(())
    }

    fn execute_enqueue(&mut self, job: EnqueueJob) -> Result<(), Error> {
        self.enqueue_with_points(
            Cow::Borrowed(&[]),
            &job.waits,
            Cuts::default(),
            false,
            false,
            Vec::new(),
            job.mapped_uploads,
            job.deferred_graphics_wait,
            job.reserved_tail,
            &job.verdict_slot,
        )?;
        Ok(())
    }

    fn execute_acquire_present_seed(
        &mut self,
        surface: &Surface,
        reserved_tail: u64,
        verdict_slot: Arc<OnceLock<Option<Arc<Snapshot>>>>,
    ) -> Result<(), Error> {
        if surface.pending_seed().is_some()
            && let Some(acquire) = self.texture_consumers.acquire(
                &self.preparation.0.seeds,
                std::iter::once(surface),
                &mut Default::default(),
            )?
        {
            self.enqueue_seed_consumer(
                Vec::new(),
                AcquirePlan::single(acquire),
                Cuts::default(),
                Vec::new(),
                false,
                false,
                Vec::new(),
                MappedUploads::default(),
                None,
                reserved_tail,
                &verdict_slot,
            )?;
        }
        Ok(())
    }

    fn seed_acquires<'a>(
        &mut self,
        groups: impl Iterator<Item = (usize, &'a [Surface])>,
    ) -> Result<AcquirePlan, Error> {
        self.texture_consumers
            .seed_acquires(&self.preparation.0.seeds, groups)
    }

    #[allow(clippy::too_many_arguments)]
    fn enqueue_seed_consumer(
        &mut self,
        buffers: Vec<vk::CommandBufferSubmitInfo<'static>>,
        plan: AcquirePlan,
        mut event_cuts: Cuts,
        graphics_waits: Vec<(usize, vk::SemaphoreSubmitInfo<'static>)>,
        shaders: bool,
        timestamps: bool,
        diagnostics: Vec<crate::predicate::diagnostic::Item>,
        mapped_uploads: MappedUploads,
        deferred_graphics_wait: Option<u64>,
        reserved_tail: u64,
        verdict_slot: &OnceLock<Option<Arc<Snapshot>>>,
    ) -> Result<u64, Error> {
        if plan.entries.is_empty() {
            return self.enqueue_with_points(
                Cow::Owned(buffers),
                &graphics_waits,
                event_cuts,
                shaders,
                timestamps,
                diagnostics,
                mapped_uploads,
                deferred_graphics_wait,
                reserved_tail,
                verdict_slot,
            );
        }
        let AcquirePlan {
            entries: acquires,
            counts,
        } = plan;
        let commands_added = acquires
            .iter()
            .map(|(_, acquire)| acquire.command_count())
            .sum::<usize>();
        let mut commands = Vec::with_capacity(buffers.len() + commands_added);
        let mut waits = Vec::with_capacity(acquires.len() + graphics_waits.len());
        let mut graphics = graphics_waits.into_iter().peekable();
        let mut inserted = 0;
        let mut previous = 0;
        let mut point_cursor = 0;
        let mut src = buffers.into_iter();
        for (before, acquire) in &acquires {
            commands.extend(src.by_ref().take(*before - previous));
            event_cuts.shift_through(&mut point_cursor, *before, inserted);
            while let Some((at, wait)) = graphics.next_if(|(at, _)| at <= before) {
                waits.push((at + inserted, wait));
            }
            if let Some(wait) = acquire.wait() {
                waits.push((commands.len(), wait));
            }
            commands.extend(
                acquire
                    .commands()
                    .map(|cmd| vk::CommandBufferSubmitInfo::default().command_buffer(cmd)),
            );
            inserted = commands.len() - *before;
            previous = *before;
        }
        commands.extend(src);
        waits.extend(graphics.map(|(at, wait)| (at + inserted, wait)));
        event_cuts.shift_through(&mut point_cursor, usize::MAX, inserted);
        let result = self.enqueue_with_points(
            Cow::Owned(commands),
            &waits,
            event_cuts,
            shaders,
            timestamps,
            diagnostics,
            mapped_uploads,
            deferred_graphics_wait,
            reserved_tail,
            verdict_slot,
        );
        if let (Ok(_), Some(c)) = (&result, counts) {
            c.trace(reserved_tail);
        }
        let lane = &mut self.texture_consumers;
        for (_, acquire) in acquires {
            match &result {
                Ok(_) => lane.accept(acquire, reserved_tail),
                Err(e) => lane.cancel(
                    acquire,
                    matches!(e, Error::Vulkan(vk::Result::ERROR_DEVICE_LOST)),
                ),
            }
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn enqueue_with_points(
        &mut self,
        buffers: Cow<'_, [vk::CommandBufferSubmitInfo<'_>]>,
        waits: &[(usize, vk::SemaphoreSubmitInfo<'_>)],
        mut event_cuts: Cuts,
        shaders: bool,
        timestamps: bool,
        diagnostics: Vec<crate::predicate::diagnostic::Item>,
        mut mapped_uploads: MappedUploads,
        deferred_graphics_wait: Option<u64>,
        reserved_tail: u64,
        verdict_slot: &OnceLock<Option<Arc<Snapshot>>>,
    ) -> Result<u64, Error> {
        let uploads = mapped_uploads.encode_with(&self.preparation, &self.maps)?;
        let Some(program) = uploads else {
            return self.enqueue_buffers(
                buffers,
                waits,
                event_cuts,
                shaders,
                timestamps,
                diagnostics,
                deferred_graphics_wait,
                reserved_tail,
                verdict_slot,
            );
        };
        let commands = program.0.encoding()?.commands();
        let mut prefix: Vec<_> = commands
            .map(|command| vk::CommandBufferSubmitInfo::default().command_buffer(command))
            .collect();
        let count = prefix.len();
        let alongside_body = !buffers.is_empty();
        prefix.extend_from_slice(&buffers);
        let waits = waits
            .iter()
            .map(|&(at, wait)| (at + count, wait))
            .collect::<Vec<_>>();
        event_cuts.offset(count);
        match self.enqueue_buffers(
            Cow::Owned(prefix),
            &waits,
            event_cuts,
            shaders,
            timestamps,
            diagnostics,
            deferred_graphics_wait,
            reserved_tail,
            verdict_slot,
        ) {
            Ok(trace_accepted_ns) => {
                mapped_uploads.accepted(reserved_tail, count, alongside_body);
                self.pending.push_back((reserved_tail, program));
                Ok(trace_accepted_ns)
            }
            Err(error) => {
                if matches!(error, Error::Vulkan(vk::Result::ERROR_DEVICE_LOST)) {
                    self.pending.push_back((u64::MAX, program));
                }
                Err(error)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn enqueue_buffers(
        &mut self,
        mut buffers: Cow<'_, [vk::CommandBufferSubmitInfo<'_>]>,
        waits: &[(usize, vk::SemaphoreSubmitInfo<'_>)],
        event_cuts: Cuts,
        shaders: bool,
        timestamps: bool,
        diagnostics: Vec<crate::predicate::diagnostic::Item>,
        deferred: Option<u64>,
        value: u64,
        verdict_slot: &OnceLock<Option<Arc<Snapshot>>>,
    ) -> Result<u64, Error> {
        debug_assert!(value > self.submitted);
        if value <= self.submitted {
            return Err(Error::Invalid("non-monotonic reserved timeline value"));
        }
        self.timeline.check_alive()?;
        self.faults.status()?;
        if (!self.pending.is_empty() && value / 16 != self.submitted / 16)
            || self.batch_timestamps.needs_retire()
        {
            self.retire()?;
        }
        let tail_shaders = event_cuts.tail_shaders(shaders);
        let mut points = event_cuts.prepare_with(self.submitted, value, &mut buffers)?;
        let adjusted = points.adjust_waits(waits);
        let waits = adjusted.as_ref();
        let snapshot = if tail_shaders || !diagnostics.is_empty() {
            let slot = self
                .faults
                .prepare(&self.preparation.0.fault, diagnostics)?;
            if let Some(command) = slot.diagnostic_command() {
                buffers
                    .to_mut()
                    .push(vk::CommandBufferSubmitInfo::default().command_buffer(command));
            }
            if let Some(command) = slot.copy_command() {
                buffers
                    .to_mut()
                    .push(vk::CommandBufferSubmitInfo::default().command_buffer(command));
            }
            Some(slot)
        } else {
            None
        };
        let body_cbs = buffers.len();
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
        let pass_timings = self.pending_pass_timings.take();
        let gpu_timing =
            if (platform::frame_trace::active() || pass_timings.is_some()) && body_cbs != 0 {
                if let Some(slot) = self.batch_timestamps.prepare(&self.ctx)? {
                    let insert_at = usize::from(epoch.is_some());
                    buffers.to_mut().insert(
                        insert_at,
                        vk::CommandBufferSubmitInfo::default().command_buffer(slot.begin_cmd),
                    );
                    Some(slot)
                } else {
                    None
                }
            } else {
                None
            };
        let signals = [vk::SemaphoreSubmitInfo::default()
            .semaphore(self.timeline.semaphore)
            .value(value)
            .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)];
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
        if gpu_timing.is_some() && merged.iter().any(|(at, _)| *at > 0) {
            for (at, _) in merged.to_mut().iter_mut() {
                if *at > 0 {
                    *at += 1;
                }
            }
        }
        let epoch_before_first_wait = own_wait.is_none() && deferred.is_none();
        let last_wait_at = merged.last().map(|(at, _)| {
            *at + usize::from(epoch.is_some() && (*at != 0 || epoch_before_first_wait))
        });
        let has_tail_snapshot_cmd = snapshot
            .as_ref()
            .is_some_and(|s| s.copy_command().is_some() || s.diagnostic_command().is_some());
        points.finish_positions(
            usize::from(epoch.is_some()) + usize::from(gpu_timing.is_some()),
            buffers.len(),
            has_tail_snapshot_cmd,
            last_wait_at,
            value,
        );
        let point_signals = points.signals(&self.timeline, value);
        // Convert the prepared snapshot and publish it into verdict_slot BEFORE
        // vkQueueSubmit2 so any observer seeing semaphore >= value is guaranteed
        // to see the exact snapshot covering this batch.
        let snapshot = snapshot.map(|s| s.into_snapshot(value));
        let planned_verdict = snapshot.clone().or_else(|| self.faults.last.clone());
        let _ = verdict_slot.set(planned_verdict);
        if let Some(slot) = &gpu_timing {
            buffers
                .to_mut()
                .push(vk::CommandBufferSubmitInfo::default().command_buffer(slot.end_cmd));
        }
        let submitted = if point_signals.is_empty() {
            super::submit::waits::queue(
                &self.ctx,
                &buffers,
                &merged,
                epoch_before_first_wait,
                epoch.is_some(),
                &signals,
                value,
            )
        } else {
            super::submit::waits::queue_points(
                &self.ctx,
                &buffers,
                &merged,
                epoch_before_first_wait,
                epoch.is_some(),
                &point_signals,
                &signals,
                value,
            )
        };
        if let Err(error) = submitted {
            let lost = error == vk::Result::ERROR_DEVICE_LOST;
            points.cancel(&mut self.faults, lost);
            if let Some(slot) = gpu_timing {
                self.batch_timestamps.cancel(slot, lost);
            }
            if let Some(slot) = epoch {
                self.timestamps.as_mut().unwrap().cancel(slot, lost);
            }
            if let Some(snapshot) = snapshot {
                self.faults.cancel_snapshot(snapshot, lost);
            }
            return self.timeline.track(Err(error.into()));
        }
        let trace_accepted_ns = if self.timeline.trace_id != 0 {
            platform::frame_trace::now_ns()
        } else {
            0
        };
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
        if let Some(timings) = &pass_timings {
            for pt in timings {
                pt.mark_submitted(value);
            }
        }
        if let Some(slot) = gpu_timing {
            self.batch_timestamps.accept(
                value,
                slot,
                body_cbs,
                trace_accepted_ns,
                self.timeline.trace_id,
                pass_timings,
            );
        }
        if let Some(slot) = epoch {
            self.timestamps.as_mut().unwrap().accept(value, slot);
        }
        let _ = points.accept(&self.timeline, &mut self.faults, value, trace_accepted_ns);
        if let Some(snapshot) = snapshot {
            self.faults.accept_snapshot(snapshot);
        }
        *self.last_verdict.lock().unwrap() = self.faults.last.clone();
        Ok(trace_accepted_ns)
    }

    fn retire(&mut self) -> Result<u64, Error> {
        let completed = self.timeline.completed()?;
        self.release(completed)?;
        Ok(completed)
    }

    fn release(&mut self, value: u64) -> Result<(), Error> {
        let initials = self.texture_consumers.retire(value);
        if !initials.is_empty() {
            let count = initials.len();
            release_on(
                &self.retirement,
                "image-initial",
                count,
                value,
                Debt::new(count, 0),
                initials,
            );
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
                        "kind=physical-prepare route=submit-worker programs={count} completed={value} detached_ns={detached} begin_ns={begin} end_ns={} discarded_tapes={} tape_bytes={}",
                        trace::now_ns(),
                        discarded.owners,
                        discarded.tape_bytes,
                    ),
                );
            }
            let debt = Debt::new(count + discarded.owners, discarded.tape_bytes);
            release_on(
                &self.retirement,
                "physical",
                count,
                value,
                debt,
                (discarded, completed),
            );
        }
        self.host_points.retire(value);
        self.batch_timestamps.retire(value);
        self.timeline.track(self.faults.retire(value))
    }
}

pub(in crate::device) fn build_event_points(
    timeline: &Arc<Timeline>,
    value: u64,
    trace_accepted_ns: u64,
    verdict_slot: &Arc<OnceLock<Option<Arc<Snapshot>>>>,
    addresses: impl Iterator<Item = u64>,
) -> Option<Arc<BTreeMap<u64, Submission>>> {
    let mut receipts = BTreeMap::new();
    for address in addresses {
        let receipt = Submission {
            timeline: timeline.clone(),
            value,
            trace_accepted_ns,
            verdict: Some(VerdictSlot::Deferred(verdict_slot.clone())),
            released_timestamps: None,
            event_points: None,
            host_points: None,
        };
        receipts.insert(address, receipt);
    }
    (!receipts.is_empty()).then(|| Arc::new(receipts))
}

impl Device {
    /// Number of batches currently queued or executing on `nvn-submit`.
    pub fn in_flight_submits(&self) -> usize {
        self.submit_lane.in_flight()
    }
}
