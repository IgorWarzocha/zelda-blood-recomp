//! Run immutable projected steps and suspend only at an exact ordered cut.
use super::*;
use crate::graphics::guest_commands::predicate::Condition;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use window::Window;

const PARALLEL_MIN_DRAWS: usize = 20;
const MAX_BUFFERED_SLOTS: usize = 32;

#[inline]
fn chunk_draw_limits(chunk_index: usize) -> (usize, usize) {
    match chunk_index {
        0 => (12, 20),
        1 => (16, 28),
        2 => (24, 36),
        _ => (32, 48),
    }
}

struct ActiveChunkGuard(Arc<AtomicUsize>);

impl Drop for ActiveChunkGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

struct Chunk {
    range: std::ops::Range<usize>,
    draws: usize,
    initial_engine: Option<u8>,
}

struct ChunkOutput {
    native: Native,
    counters: crate::graphics::native_backend::PreparationCounts,
    captures: usize,
    admitted: usize,
    compute: usize,
    recorded: usize,
    operation_seals: usize,
    result: Result<(), BootFault>,
}

enum StreamSlot {
    Ready(Native),
    Retained(Arc<Native>),
    Chunk(nvn::PreparedMetadata<ChunkOutput>),
}

/// Submission-scoped FIFO publication ring shared across lists and serial cuts.
/// Keeps parallel chunk workers fed while publishing completed head slots in
/// strict guest order and preserving exact first-fault precedence.
pub(in crate::graphics::guest_commands) struct OrderedStream {
    cancelled: Arc<AtomicBool>,
    active_chunks: Arc<AtomicUsize>,
    slots: VecDeque<StreamSlot>,
    max_active: usize,
    max_buffered: usize,
    values: Option<Arc<BTreeMap<u64, u64>>>,
    caches: Arc<Caches>,
    samples: Option<nvn::Samples>,
    recording_pool: Arc<nvn::RecordingPool>,
    queue: u32,
    modes: DeviceModes,
    scene_enabled: bool,
    admitted: usize,
    compute: usize,
    recorded: usize,
    operation_seals: usize,
    failed: bool,
}

impl Drop for OrderedStream {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        while let Some(slot) = self.slots.pop_front() {
            if let StreamSlot::Chunk(job) = slot {
                job.cancel_deferred();
            }
        }
    }
}

impl OrderedStream {
    pub(in crate::graphics::guest_commands) fn new(runtime: &Realization<'_>) -> Self {
        let max_active = runtime
            .recording_pool
            .worker_count()
            .saturating_sub(2)
            .clamp(2, 10);
        let max_buffered = MAX_BUFFERED_SLOTS.max(max_active);
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            active_chunks: Arc::new(AtomicUsize::new(0)),
            slots: VecDeque::with_capacity(max_buffered),
            max_active,
            max_buffered,
            values: None,
            caches: runtime.caches().clone(),
            samples: runtime.samples.cloned(),
            recording_pool: runtime.recording_pool.clone(),
            queue: runtime.queue,
            modes: runtime.modes,
            scene_enabled: runtime.scene_enabled,
            admitted: 0,
            compute: 0,
            recorded: 0,
            operation_seals: 0,
            failed: false,
        }
    }

    pub(in crate::graphics::guest_commands::list) fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    fn push_ready_sync(&mut self, native: Native) {
        if !native.span.is_empty() {
            self.slots.push_back(StreamSlot::Ready(native));
        }
    }

    fn push_retained_sync(&mut self, native: Arc<Native>) {
        if !native.span.is_empty() {
            self.slots.push_back(StreamSlot::Retained(native));
        }
    }

    pub(in crate::graphics::guest_commands::list) async fn push_retained(
        &mut self,
        native: Arc<Native>,
        runtime: &mut Realization<'_>,
        output: &mut Output<'_>,
    ) -> Result<(), BootFault> {
        if native.span.is_empty() {
            return Ok(());
        }
        if self.slots.is_empty() {
            return output.whole(native);
        }
        self.drain_ready(runtime, output).await?;
        if self.slots.is_empty() {
            return output.whole(native);
        }
        self.wait_for_slot(runtime, output, false).await?;
        self.slots.push_back(StreamSlot::Retained(native));
        Ok(())
    }

    async fn push_chunk(
        &mut self,
        plan: &Arc<ExecutionPlan>,
        chunk: &Chunk,
        incoming: &Arc<Context>,
        runtime: &mut Realization<'_>,
        output: &mut Output<'_>,
    ) -> Result<(), BootFault> {
        self.drain_ready(runtime, output).await?;
        self.wait_for_slot(runtime, output, true).await?;
        if runtime.frozen() {
            yield_owner().await;
        }
        let values = self
            .values
            .get_or_insert_with(|| Arc::new(runtime.values.clone()))
            .clone();
        let plan = plan.clone();
        let range = chunk.range.clone();
        let initial_engine = chunk.initial_engine;
        let incoming = incoming.clone();
        let caches = self.caches.clone();
        let mut device = runtime.device.fork();
        let resources = runtime.resources.fork();
        let pool = self.recording_pool.clone();
        let samples = self.samples.clone();
        let cancelled = self.cancelled.clone();
        let queue = self.queue;
        let modes = self.modes;
        let scene_enabled = self.scene_enabled;
        self.active_chunks.fetch_add(1, Ordering::AcqRel);
        let active_guard = ActiveChunkGuard(self.active_chunks.clone());
        let job = self
            .recording_pool
            .prepare_owned("command_chunk", chunk.draws, move || {
                let _active_guard = active_guard;
                let mut chunk_window = Window::new(false);
                chunk_window.native.engine = initial_engine;
                let mut owner = Realize {
                    queue,
                    samples: samples.as_ref(),
                    values: &values,
                    device: &mut device,
                    resources: &resources,
                    shaders: &caches.shaders,
                    render: &caches.render,
                    recording_pool: &pool,
                    modes,
                    scene_enabled,
                };
                let mut result = chunk_window.execute_chunk_steps(
                    &plan.steps[range],
                    &incoming,
                    &mut owner,
                    &cancelled,
                );
                if !cancelled.load(Ordering::Acquire) {
                    if let Err(error) = chunk_window.seal_with(&owner) {
                        if result.is_ok() {
                            result = Err(error);
                        }
                    }
                }
                let (admitted, compute, recorded, operation_seals) = chunk_window.chunk_stats();
                let counters = device.counters();
                let captures = resources.captures();
                ChunkOutput {
                    native: chunk_window.native,
                    counters,
                    captures,
                    admitted,
                    compute,
                    recorded,
                    operation_seals,
                    result,
                }
            });
        self.slots.push_back(StreamSlot::Chunk(job));
        Ok(())
    }

    pub(in crate::graphics::guest_commands::list) async fn drain_ready(
        &mut self,
        runtime: &mut Realization<'_>,
        output: &mut Output<'_>,
    ) -> Result<(), BootFault> {
        loop {
            let ready = match self.slots.front() {
                Some(StreamSlot::Ready(_) | StreamSlot::Retained(_)) => true,
                Some(StreamSlot::Chunk(job)) => job.ready(),
                None => false,
            };
            if !ready {
                break;
            }
            if runtime.frozen() {
                yield_owner().await;
            }
            match self.slots.pop_front().unwrap() {
                StreamSlot::Ready(mut native) => {
                    if let Err(error) = output.move_prefix(&mut native) {
                        self.failed = true;
                        return Err(error);
                    }
                }
                StreamSlot::Retained(native) => {
                    if let Err(error) = output.whole(native) {
                        self.failed = true;
                        return Err(error);
                    }
                }
                StreamSlot::Chunk(head) => {
                    let mut chunk = match head.finish().map_err(fault) {
                        Ok(chunk) => chunk,
                        Err(error) => {
                            self.failed = true;
                            return Err(error);
                        }
                    };
                    runtime.device.include_counters(chunk.counters);
                    runtime.resources.include_captures(chunk.captures);
                    self.admitted += chunk.admitted;
                    self.compute += chunk.compute;
                    self.recorded += chunk.recorded;
                    self.operation_seals += chunk.operation_seals;
                    if let Err(error) = output.move_prefix(&mut chunk.native) {
                        self.failed = true;
                        return Err(error);
                    }
                    if let Err(error) = chunk.result {
                        self.failed = true;
                        return Err(error);
                    }
                }
            }
        }
        Ok(())
    }

    async fn wait_for_slot(
        &mut self,
        runtime: &mut Realization<'_>,
        output: &mut Output<'_>,
        need_active: bool,
    ) -> Result<(), BootFault> {
        while self.slots.len() >= self.max_buffered
            || (need_active && self.active_chunks.load(Ordering::Acquire) >= self.max_active)
        {
            self.drain_ready(runtime, output).await?;
            if self.slots.len() < self.max_buffered
                && (!need_active || self.active_chunks.load(Ordering::Acquire) < self.max_active)
            {
                break;
            }
            if runtime.frozen() {
                yield_owner().await;
            }
            let wait_for_active = need_active && self.slots.len() < self.max_buffered;
            let active_chunks = &self.active_chunks;
            let max_active = self.max_active;
            let pool = &self.recording_pool;
            let slots = &mut self.slots;
            std::future::poll_fn(|cx| {
                match slots.front_mut() {
                    Some(StreamSlot::Chunk(job)) => {
                        if job.poll_ready(pool, cx).is_ready() {
                            return std::task::Poll::Ready(());
                        }
                    }
                    _ => return std::task::Poll::Ready(()),
                }
                if wait_for_active {
                    if active_chunks.load(Ordering::Acquire) < max_active {
                        return std::task::Poll::Ready(());
                    }
                    for slot in slots.iter().skip(1) {
                        if let StreamSlot::Chunk(job) = slot
                            && job.poll_ready_passive(cx).is_ready()
                            && active_chunks.load(Ordering::Acquire) < max_active
                        {
                            return std::task::Poll::Ready(());
                        }
                    }
                }
                std::task::Poll::Pending
            })
            .await;
        }
        Ok(())
    }

    pub(in crate::graphics::guest_commands) async fn drain_all(
        &mut self,
        runtime: &mut Realization<'_>,
        publisher: &mut dyn Publisher,
    ) -> Result<(), BootFault> {
        let mut output = Output::new(publisher);
        self.drain_all_to(runtime, &mut output).await
    }

    pub(in crate::graphics::guest_commands::list) async fn drain_all_to(
        &mut self,
        runtime: &mut Realization<'_>,
        output: &mut Output<'_>,
    ) -> Result<(), BootFault> {
        while !self.slots.is_empty() {
            self.drain_ready(runtime, output).await?;
            if self.slots.is_empty() {
                break;
            }
            if runtime.frozen() {
                yield_owner().await;
            }
            let pool = &self.recording_pool;
            let slots = &mut self.slots;
            std::future::poll_fn(|cx| match slots.front_mut() {
                Some(StreamSlot::Chunk(job)) => job.poll_ready(pool, cx),
                _ => std::task::Poll::Ready(()),
            })
            .await;
        }
        Ok(())
    }

    /// Preserve exact guest first-fault precedence when a producer step or
    /// subsequent list faults while earlier slots are still in flight.
    pub(in crate::graphics::guest_commands) async fn finish_with_error(
        &mut self,
        error: BootFault,
        runtime: &mut Realization<'_>,
        publisher: &mut dyn Publisher,
    ) -> BootFault {
        let mut output = Output::new(publisher);
        self.finish_with_error_to(error, runtime, &mut output).await
    }

    pub(in crate::graphics::guest_commands::list) async fn finish_with_error_to(
        &mut self,
        error: BootFault,
        runtime: &mut Realization<'_>,
        output: &mut Output<'_>,
    ) -> BootFault {
        if self.failed || self.slots.is_empty() {
            return error;
        }
        match self.drain_all_to(runtime, output).await {
            Ok(()) => error,
            Err(earlier) => earlier,
        }
    }

    pub(in crate::graphics::guest_commands) fn report(&self, queue: u32) {
        if self.admitted != 0 {
            platform::frame_trace::event(
                "nvn_command_window",
                format_args!(
                    "queue_identity={queue} admitted={} compute={} recorded={} waits=0 capacity_waits=0 operation_seals={} peak_launches=0 peak_entries=0 peak_entry_slot_bytes=0",
                    self.admitted, self.compute, self.recorded, self.operation_seals,
                ),
            );
        }
    }
}

/// Buffers inline or retained-miss publications behind in-flight parallel
/// chunks in strict guest FIFO order without draining the shared stream.
struct BufferedPublisher<'a> {
    ordered: &'a mut OrderedStream,
}

impl Publisher for BufferedPublisher<'_> {
    fn wants_prefix(&self) -> bool {
        false
    }

    fn publish(&mut self, span: Publication<'_>) -> Result<(), BootFault> {
        match span {
            Publication::Produced(body) => {
                if !body.is_empty() {
                    let mut native = Native::default();
                    native.requirements.stream();
                    std::mem::swap(&mut native.span, body);
                    self.ordered.push_ready_sync(native);
                }
                Ok(())
            }
            Publication::Borrowed {
                body,
                programs,
                points,
            } => {
                let program_rows = &body.programs[programs..];
                let point_rows = &body.points[points..];
                if !program_rows.is_empty() || !point_rows.is_empty() {
                    let mut native = Native::default();
                    native.requirements.stream();
                    native.span.programs.extend_from_slice(program_rows);
                    for (at, point) in point_rows {
                        native.span.push_point(at - programs, point.clone());
                    }
                    self.ordered.push_ready_sync(native);
                }
                Ok(())
            }
            Publication::Retained(native) => {
                self.ordered.push_retained_sync(native);
                Ok(())
            }
        }
    }
}

impl ExecutionPlan {
    fn apply_outgoing(
        &self,
        list: &List,
        incoming: &Context,
        values: &BTreeMap<u64, u64>,
    ) -> Result<Context, BootFault> {
        match &self.outgoing {
            Some(outgoing) => outgoing.apply(incoming, values),
            None => incoming.applied(&list.patch, values),
        }
    }

    pub(in crate::graphics::guest_commands::list) async fn execute(
        self: &Arc<Self>,
        list: &List,
        incoming: &Context,
        runtime: &mut Realization<'_>,
        output: &mut Output<'_>,
        ordered: Option<&mut OrderedStream>,
        retain: bool,
    ) -> Result<(Arc<Native>, Context), BootFault> {
        if let Some(ordered) = ordered {
            return self
                .execute_with_stream(list, incoming, runtime, output, ordered, retain)
                .await;
        }
        let mut local_ordered = OrderedStream::new(runtime);
        let result = self
            .execute_with_stream(list, incoming, runtime, output, &mut local_ordered, retain)
            .await;
        let result = match result {
            Ok(done) => match local_ordered.drain_all_to(runtime, output).await {
                Ok(()) => Ok(done),
                Err(error) => Err(error),
            },
            Err(error) => Err(local_ordered
                .finish_with_error_to(error, runtime, output)
                .await),
        };
        local_ordered.report(runtime.queue);
        result
    }

    async fn execute_with_stream(
        self: &Arc<Self>,
        list: &List,
        incoming: &Context,
        runtime: &mut Realization<'_>,
        output: &mut Output<'_>,
        ordered: &mut OrderedStream,
        retain: bool,
    ) -> Result<(Arc<Native>, Context), BootFault> {
        platform::frame_trace::event(
            "nvn_execution_plan",
            format_args!(
                "plan={} list={} queue_identity={} reservation={} steps={} draws={} other_launches={} boundary_calls={} sample_operations={}",
                self.as_ref() as *const Self as usize,
                list.id,
                runtime.queue,
                runtime.reservation,
                self.steps.len(),
                self.draws,
                self.other_launches,
                self.boundary_calls,
                self.sample_operations,
            ),
        );
        let mut window = Window::new(retain);
        let shader_lead = runtime.shader_lead();
        let mut shared_incoming: Option<Arc<Context>> = None;
        let result = async {
            let lead_live = shader_lead.live();
            let mut previewed = if !lead_live && self.local_analysis_ready.load(Ordering::Relaxed) {
                self.steps.len()
            } else {
                0
            };
            let mut plan_all_ready = !lead_live && previewed == 0;
            let mut at = 0usize;
            let mut inline_until = 0usize;
            let mut samples_open = false;
            while at < self.steps.len() {
                if !retain
                    && !samples_open
                    && at >= inline_until
                    && is_parallel_step(&self.steps[at], incoming, runtime, window.native.engine)
                {
                    let mut end = at;
                    let mut draws = 0usize;
                    let mut scan_engine = window.native.engine;
                    let mut run_samples_open = false;
                    while end < self.steps.len()
                        && is_parallel_step(&self.steps[end], incoming, runtime, scan_engine)
                    {
                        match &self.steps[end] {
                            Step::Draw { .. } => draws += 1,
                            Step::Point(Point::Engine(engine)) => scan_engine = Some(*engine),
                            Step::Samples { destination: None } => run_samples_open = true,
                            Step::Samples {
                                destination: Some(_),
                            } => run_samples_open = false,
                            _ => {}
                        }
                        end += 1;
                    }
                    if draws >= PARALLEL_MIN_DRAWS {
                        let chunks = slice_chunks(
                            &self.steps,
                            at..end,
                            incoming,
                            runtime.values,
                            window.native.engine,
                        );
                        if chunks.len() > 1 || !ordered.is_empty() {
                            while previewed < end {
                                let step_end = (previewed + source_inputs::LOOKAHEAD_STEPS)
                                    .min(self.steps.len());
                                let (stepped, ready) = source_inputs::nominate(
                                    &self.steps[previewed..step_end],
                                    incoming,
                                    runtime,
                                    &shader_lead,
                                );
                                previewed += stepped;
                                plan_all_ready &= ready;
                                if plan_all_ready
                                    && previewed >= self.steps.len()
                                    && self.self_contained_sources
                                {
                                    self.local_analysis_ready.store(true, Ordering::Relaxed);
                                }
                            }
                            if ordered.is_empty() {
                                window.advance(runtime, output, true).await?;
                                window.seal(runtime)?;
                                window.publish(output)?;
                            } else {
                                let mut buffered = BufferedPublisher { ordered };
                                let mut sink = Output::new(&mut buffered);
                                window.advance(runtime, &mut sink, true).await?;
                                window.seal(runtime)?;
                                window.publish(&mut sink)?;
                            }
                            platform::frame_trace::event(
                                "nvn_parallel_chunks",
                                format_args!(
                                    "list={} retain={retain} draws={draws} chunks={}",
                                    list.id,
                                    chunks.len(),
                                ),
                            );
                            let chunk_incoming =
                                shared_incoming.get_or_insert_with(|| Arc::new(incoming.clone()));
                            for chunk in &chunks {
                                ordered
                                    .push_chunk(self, chunk, chunk_incoming, runtime, output)
                                    .await?;
                            }
                            window.native.engine = scan_engine;
                            samples_open = run_samples_open;
                            at = end;
                            continue;
                        }
                    }
                    inline_until = end;
                }
                if runtime.frozen() {
                    yield_owner().await;
                } else if at != 0 && at % 128 == 0 {
                    // Lend completed work before yielding the actor to
                    // another queue. Do not split a recording per draw or
                    // at every already-running stage head.
                    if ordered.is_empty() {
                        window.publish_demand(runtime, output)?;
                    } else {
                        ordered.drain_ready(runtime, output).await?;
                    }
                    yield_owner().await;
                }
                if at == previewed {
                    let end = (at + source_inputs::LOOKAHEAD_STEPS).min(self.steps.len());
                    let (stepped, ready) = source_inputs::nominate(
                        &self.steps[at..end],
                        incoming,
                        runtime,
                        &shader_lead,
                    );
                    previewed += stepped;
                    plan_all_ready &= ready;
                    if plan_all_ready
                        && previewed >= self.steps.len()
                        && self.self_contained_sources
                    {
                        self.local_analysis_ready.store(true, Ordering::Relaxed);
                    }
                }
                if samples_open
                    && !ordered.is_empty()
                    && !is_parallel_step(&self.steps[at], incoming, runtime, window.native.engine)
                {
                    ordered.drain_all_to(runtime, output).await?;
                }
                let step = &self.steps[at];
                at += 1;
                if ordered.is_empty() {
                    self.execute_inline_step(
                        step,
                        incoming,
                        runtime,
                        output,
                        None,
                        &mut window,
                        &mut samples_open,
                    )
                    .await?;
                } else {
                    match step {
                        Step::Call { list: child, patch } => {
                            {
                                let mut buffered = BufferedPublisher { ordered };
                                let mut sink = Output::new(&mut buffered);
                                window.advance(runtime, &mut sink, true).await?;
                                window.seal(runtime)?;
                                window.publish(&mut sink)?;
                            }
                            let context = incoming.applied(patch, runtime.values)?;
                            let (child_native, _) = Box::pin(
                                child.realize_pipelined_to(&context, runtime, output, ordered),
                            )
                            .await?;
                            window.include_child(&child_native)?;
                        }
                        other => {
                            {
                                let mut buffered = BufferedPublisher { ordered };
                                let mut sink = Output::new(&mut buffered);
                                self.execute_inline_step(
                                    other,
                                    incoming,
                                    runtime,
                                    &mut sink,
                                    None,
                                    &mut window,
                                    &mut samples_open,
                                )
                                .await?;
                            }
                            ordered.drain_ready(runtime, output).await?;
                        }
                    }
                }
            }
            if ordered.is_empty() {
                window.advance(runtime, output, true).await?;
                window.seal(runtime)?;
                window.publish(output)?;
            } else {
                {
                    let mut buffered = BufferedPublisher { ordered };
                    let mut sink = Output::new(&mut buffered);
                    window.advance(runtime, &mut sink, true).await?;
                    window.seal(runtime)?;
                    window.publish(&mut sink)?;
                }
                ordered.drain_ready(runtime, output).await?;
            }
            self.apply_outgoing(list, incoming, runtime.values)
        }
        .await;
        if result.is_err() {
            // Preserve the completed prefix before draining admitted suffix
            // jobs for accounting. Failed recording calls roll back their own
            // appended operations, so neither a driver patch nor a partial
            // draw escapes through this seal.
            if ordered.is_empty() {
                let _ = window.seal(runtime).and_then(|()| window.publish(output));
            } else {
                let mut buffered = BufferedPublisher { ordered };
                let mut sink = Output::new(&mut buffered);
                let _ = window
                    .seal(runtime)
                    .and_then(|()| window.publish(&mut sink));
            }
            window.finish_unrecorded(runtime).await;
        }
        window.report(runtime.queue);
        result.map(|outgoing| (Arc::new(window.native), outgoing))
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_inline_step(
        &self,
        step: &Step,
        incoming: &Context,
        runtime: &mut Realization<'_>,
        output: &mut Output<'_>,
        _unused: Option<()>,
        window: &mut Window,
        samples_open: &mut bool,
    ) -> Result<(), BootFault> {
        match step {
            Step::Draw { draw, site, local } => {
                let operands = LaunchOperands::new(local, incoming, runtime.values);
                let sources = render::DrawSources::new(*draw, &operands);
                let boundary = scene_boundary(sources.original(1), runtime.scene_enabled);
                if !matches!(boundary, Ok(false)) {
                    window.advance(runtime, output, true).await?;
                }
                let boundary = boundary?;
                let condition = sources.condition;
                source_inputs::join(sources.analysis(), window, runtime, output).await?;
                if let Err(error) = window
                    .capture_draw(site, sources, &operands, condition, false, runtime)
                    .await
                {
                    window.advance(runtime, output, true).await?;
                    return Err(error);
                }
                if boundary {
                    window.advance(runtime, output, true).await?;
                }
            }
            Step::Dispatch {
                dispatch,
                site,
                local,
            } => {
                let operands = LaunchOperands::new(local, incoming, runtime.values);
                let boundary = scene_boundary(operands.source(5), runtime.scene_enabled);
                if !matches!(boundary, Ok(false)) {
                    window.advance(runtime, output, true).await?;
                }
                let boundary = boundary?;
                source_inputs::join(
                    source_inputs::dispatch_inputs(&operands),
                    window,
                    runtime,
                    output,
                )
                .await?;
                if let Err(error) = window
                    .capture_dispatch(site, *dispatch, &operands, runtime)
                    .await
                {
                    window.advance(runtime, output, true).await?;
                    return Err(error);
                }
                if boundary {
                    window.advance(runtime, output, true).await?;
                }
            }
            Step::Samples { destination } => {
                let Some(samples) = runtime.samples.cloned() else {
                    window.advance(runtime, output, true).await?;
                    return Err(fault("NVN samples passed needs precise occlusion queries"));
                };
                let resolved = destination
                    .map(|at| runtime.device.binding(at, 16))
                    .transpose()
                    .map_err(fault)?;
                *samples_open = destination.is_none();
                window.samples(samples, resolved);
            }
            Step::Timestamp { address, top } => {
                let target = runtime.device.binding(*address, 16).map_err(fault)?;
                window.timestamp(target, *top);
            }
            Step::Barrier {
                barrier,
                standalone,
            } => window.barrier(*barrier, *standalone),
            Step::Native(program) => {
                window.advance(runtime, output, true).await?;
                window.seal(runtime)?;
                // `Accepted` owns an active metadata read lease on this actor; project
                // the pre-sealed native chunk now so `nvn-queue-progr` skips `Plan::build`.
                runtime.resources.issue_plan().finish_retained(program);
                window
                    .native
                    .requirements
                    .mappings(program.mapping_witnesses());
                window.native.span.programs.push(program.clone());
            }
            Step::Point(point) => {
                if matches!(point, Point::Engine(engine) if window.native.engine == Some(*engine)) {
                    return Ok(());
                }
                window.advance(runtime, output, true).await?;
                window.seal(runtime)?;
                window
                    .native
                    .point(window.native.span.programs.len(), point);
            }
            Step::StateBoundary { engine } => {
                if window.native.engine != Some(*engine) {
                    window.advance(runtime, output, true).await?;
                    window.seal(runtime)?;
                    // Keep the caller's prefix and its failure ahead
                    // of the first real engine point in the child.
                    window.publish(output)?;
                    window
                        .native
                        .point(window.native.span.programs.len(), &Point::Engine(*engine));
                }
            }
            Step::Call { list, patch } => {
                window.advance(runtime, output, true).await?;
                window.seal(runtime)?;
                window.publish(output)?;
                let context = incoming.applied(patch, runtime.values)?;
                let (child, _) = Box::pin(list.realize_to(&context, runtime, output)).await?;
                window.include_child(&child)?;
            }
            Step::Launch {
                source,
                index,
                local,
            } => {
                window.advance(runtime, output, true).await?;
                window.seal(runtime)?;
                let Part::Launch { operation, .. } = &source[*index] else {
                    unreachable!("compiled non-draw launch")
                };
                let operands = LaunchOperands::new(local, incoming, runtime.values);
                runtime.run(|owner| {
                    encode_other(
                        operation,
                        &operands,
                        owner,
                        &mut window.native,
                        &mut window.pending,
                    )
                })?;
                if window.pending.is_some() {
                    window.mark_unconditional();
                }
            }
        }
        window.advance(runtime, output, false).await
    }
}

fn is_parallel_step(
    step: &Step,
    incoming: &Context,
    runtime: &Realization<'_>,
    engine: Option<u8>,
) -> bool {
    match step {
        Step::Draw { local, .. } => {
            if !runtime.scene_enabled {
                return true;
            }
            let operands = LaunchOperands::new(local, incoming, runtime.values);
            matches!(scene_boundary(operands.source(1), true), Ok(false))
        }
        Step::Dispatch { local, .. } => {
            if !runtime.scene_enabled {
                return true;
            }
            let operands = LaunchOperands::new(local, incoming, runtime.values);
            matches!(scene_boundary(operands.source(5), true), Ok(false))
        }
        Step::Samples { .. }
        | Step::Timestamp { .. }
        | Step::Barrier { .. }
        | Step::Native(_)
        | Step::Launch { .. } => true,
        Step::Point(point) => matches!(
            point,
            Point::Engine(_) | Point::Event(_) | Point::Fence(_) | Point::Wait(_)
        ),
        // A same-engine state boundary is a no-op in serial execution; an actual
        // engine switch stays outside parallel runs so it keeps its publish cut.
        Step::StateBoundary { engine: target } => engine == Some(*target),
        Step::Call { .. } => false,
    }
}

/// Partition a parallelizable run into balanced draw chunks without ever
/// splitting between a `Samples(None)` reset and its paired `Samples(Some)`
/// report or splitting mid-conditional draw group.
fn slice_chunks(
    steps: &[Step],
    run: std::ops::Range<usize>,
    incoming: &Context,
    values: &BTreeMap<u64, u64>,
    mut engine: Option<u8>,
) -> Vec<Chunk> {
    let mut chunks = Vec::new();
    let mut chunk_start = run.start;
    let mut chunk_draws = 0usize;
    let mut chunk_engine = engine;
    let mut samples_open = false;
    let mut open_condition: Option<Condition> = None;

    for idx in run.start..run.end {
        let step_draw = match &steps[idx] {
            Step::Draw { draw, local, .. } => {
                let operands = LaunchOperands::new(local, incoming, values);
                Some(render::DrawSources::activity(*draw, &operands))
            }
            _ => None,
        };
        if matches!(step_draw, Some((false, _))) {
            continue;
        }
        let step_condition = step_draw.and_then(|(_, condition)| condition);
        let (target_draws, max_draws) = chunk_draw_limits(chunks.len());
        if !samples_open
            && chunk_draws >= target_draws
            && (open_condition.is_none()
                || step_condition != open_condition
                || chunk_draws >= max_draws)
        {
            chunks.push(Chunk {
                range: chunk_start..idx,
                draws: chunk_draws.max(1),
                initial_engine: chunk_engine,
            });
            chunk_start = idx;
            chunk_draws = 0;
            chunk_engine = engine;
            open_condition = None;
        }
        match &steps[idx] {
            Step::Draw { .. } => {
                chunk_draws += 1;
                open_condition = step_condition;
            }
            Step::Samples { destination: None } => {
                samples_open = true;
                open_condition = None;
            }
            Step::Samples {
                destination: Some(_),
            } => {
                samples_open = false;
                open_condition = None;
            }
            Step::Dispatch { .. }
            | Step::Timestamp { .. }
            | Step::Barrier { .. }
            | Step::Native(_)
            | Step::Launch { .. } => {
                open_condition = None;
            }
            Step::Point(Point::Engine(next)) => {
                if engine != Some(*next) {
                    engine = Some(*next);
                    open_condition = None;
                }
            }
            Step::Point(_) => {
                open_condition = None;
            }
            Step::StateBoundary { .. } => {}
            Step::Call { .. } => unreachable!("call step in parallel chunk run"),
        }
    }
    if chunk_start < run.end {
        chunks.push(Chunk {
            range: chunk_start..run.end,
            draws: chunk_draws.max(1),
            initial_engine: chunk_engine,
        });
    }
    chunks
}

fn scene_boundary(
    source: Option<&Arc<shader::native::Source>>,
    enabled: bool,
) -> Result<bool, BootFault> {
    if enabled {
        guest_shaders::scene_boundary(source)
    } else {
        Ok(false)
    }
}

// A projected clear keeps its original conditional failure and completion boundary.
pub(super) fn encode_other(
    operation: &Launch,
    operands: &LaunchOperands<'_>,
    owner: &mut Realize<'_>,
    native: &mut Native,
    pending: &mut Option<nvn::Recording>,
) -> Result<(), BootFault> {
    let condition = if matches!(operation, Launch::Clear(_)) {
        operands
            .graphics()
            .render_mode()
            .and_then(|mode| mode.condition())
    } else {
        None
    };
    if let Some(test) = condition {
        native.flush(owner, pending)?;
        let mut body = Native::default();
        let mut recording = None;
        if let Err(error) = body
            .encode_projected(operation, operands, owner, &mut recording)
            .and_then(|()| body.flush(owner, &mut recording))
        {
            body = Native::default();
            body.unstable = true;
            body.point(0, &Point::Failure(Arc::new(error)));
        }
        native.requirements.contextual();
        native.point(
            native.span.programs.len(),
            &Point::Conditional {
                test,
                programs: body.span.programs.len(),
                points: body.span.points.len(),
                scene_window_reference: false,
                input_plan: None,
            },
        );
        native.append(&body)
    } else {
        native.encode_projected(operation, operands, owner, pending)
    }
}
