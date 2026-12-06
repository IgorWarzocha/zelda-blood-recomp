//! Run immutable projected steps and suspend only at an exact ordered cut.
use super::*;
use crate::graphics::guest_commands::predicate::Condition;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use window::Window;

const PARALLEL_MIN_DRAWS: usize = 20;
const CHUNK_TARGET_DRAWS: usize = 96;
const CHUNK_MAX_DRAWS: usize = 160;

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

struct ChunkQueue {
    cancelled: Arc<AtomicBool>,
    in_flight: VecDeque<nvn::PreparedMetadata<ChunkOutput>>,
}

impl Drop for ChunkQueue {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        while let Some(job) = self.in_flight.pop_front() {
            job.cancel_deferred();
        }
    }
}

impl ExecutionPlan {
    pub(in crate::graphics::guest_commands::list) async fn execute(
        self: &Arc<Self>,
        list: u64,
        incoming: &Context,
        runtime: &mut Realization<'_>,
        output: &mut Output<'_>,
        retain: bool,
    ) -> Result<(Arc<Native>, Context), BootFault> {
        platform::frame_trace::event(
            "nvn_execution_plan",
            format_args!(
                "plan={} list={list} queue_identity={} reservation={} steps={} draws={} other_launches={} boundary_calls={} sample_operations={}",
                self.as_ref() as *const Self as usize,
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
            while at < self.steps.len() {
                if at >= inline_until
                    && is_parallel_step(&self.steps[at], incoming, runtime, window.native.engine)
                {
                    let mut end = at;
                    let mut draws = 0usize;
                    let mut scan_engine = window.native.engine;
                    while end < self.steps.len()
                        && is_parallel_step(&self.steps[end], incoming, runtime, scan_engine)
                    {
                        match &self.steps[end] {
                            Step::Draw { .. } => draws += 1,
                            Step::Point(Point::Engine(engine)) => scan_engine = Some(*engine),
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
                        if chunks.len() > 1 {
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
                            window.advance(runtime, output, true).await?;
                            window.seal(runtime)?;
                            window.publish(output)?;
                            self.execute_parallel_chunks(
                                list,
                                draws,
                                &chunks,
                                incoming,
                                runtime,
                                output,
                                &mut window,
                            )
                            .await?;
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
                    window.publish_demand(runtime, output)?;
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
                let step = &self.steps[at];
                at += 1;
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
                        source_inputs::join(sources.analysis(), &mut window, runtime, output)
                            .await?;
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
                            &mut window,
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
                        window
                            .native
                            .requirements
                            .mappings(program.mapping_witnesses());
                        window.native.span.programs.push(program.clone());
                    }
                    Step::Point(point) => {
                        if matches!(point, Point::Engine(engine) if window.native.engine == Some(*engine))
                        {
                            continue;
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
                            window.native.point(
                                window.native.span.programs.len(),
                                &Point::Engine(*engine),
                            );
                        }
                    }
                    Step::Call { list, patch } => {
                        window.advance(runtime, output, true).await?;
                        window.seal(runtime)?;
                        window.publish(output)?;
                        let context = incoming.applied(patch, runtime.values)?;
                        let (child, _) =
                            Box::pin(list.realize_to(&context, runtime, output)).await?;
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
                window.advance(runtime, output, false).await?;
            }
            window.advance(runtime, output, true).await?;
            window.seal(runtime)?;
            window.publish(output)?;
            self.outgoing.apply(incoming, runtime.values)
        }
        .await;
        if result.is_err() {
            // Preserve the completed prefix before draining admitted suffix
            // jobs for accounting. Failed recording calls roll back their own
            // appended operations, so neither a driver patch nor a partial
            // draw escapes through this seal.
            let _ = window.seal(runtime).and_then(|()| window.publish(output));
            window.finish_unrecorded(runtime).await;
        }
        window.report(runtime.queue);
        result.map(|outgoing| (Arc::new(window.native), outgoing))
    }

    async fn execute_parallel_chunks(
        self: &Arc<Self>,
        list: u64,
        draws: usize,
        chunks: &[Chunk],
        incoming: &Context,
        runtime: &mut Realization<'_>,
        output: &mut Output<'_>,
        window: &mut Window,
    ) -> Result<(), BootFault> {
        let retain = window.retained();
        platform::frame_trace::event(
            "nvn_parallel_chunks",
            format_args!(
                "list={list} retain={retain} draws={draws} chunks={}",
                chunks.len(),
            ),
        );
        // Decouple active chunk workers from the ordered publication ring so a
        // single slow head chunk never stalls other workers (ordered_encoding
        // preempts chunks via WorkQueue::required priority).
        let max_active = runtime
            .recording_pool
            .worker_count()
            .saturating_sub(2)
            .clamp(2, 10);
        let max_buffered = chunks.len().min(max_active * 4).max(max_active);
        let active_chunks = Arc::new(AtomicUsize::new(0));
        let incoming = Arc::new(incoming.clone());
        let values = Arc::new(runtime.values.clone());
        let caches = runtime.caches().clone();
        let samples = runtime.samples.cloned();
        let recording_pool = runtime.recording_pool.clone();
        let queue = runtime.queue;
        let modes = runtime.modes;
        let scene_enabled = runtime.scene_enabled;
        let mut chunk_queue = ChunkQueue {
            cancelled: Arc::new(AtomicBool::new(false)),
            in_flight: VecDeque::with_capacity(max_buffered),
        };
        let mut next = 0usize;

        let dispatch = |chunk: &Chunk,
                        cancelled: &Arc<AtomicBool>,
                        active_chunks: &Arc<AtomicUsize>,
                        runtime: &Realization<'_>|
         -> nvn::PreparedMetadata<ChunkOutput> {
            let plan = self.clone();
            let range = chunk.range.clone();
            let initial_engine = chunk.initial_engine;
            let incoming = incoming.clone();
            let values = values.clone();
            let caches = caches.clone();
            let mut device = runtime.device.fork();
            let resources = runtime.resources.fork();
            let pool = recording_pool.clone();
            let samples = samples.clone();
            let cancelled = cancelled.clone();
            active_chunks.fetch_add(1, Ordering::AcqRel);
            let active_guard = ActiveChunkGuard(active_chunks.clone());
            runtime
                .recording_pool
                .prepare_owned("command_chunk", chunk.draws, move || {
                    let _active_guard = active_guard;
                    let mut chunk_window = Window::new(retain);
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
                })
        };

        while !chunk_queue.in_flight.is_empty() || next < chunks.len() {
            while next < chunks.len()
                && chunk_queue.in_flight.len() < max_buffered
                && active_chunks.load(Ordering::Acquire) < max_active
            {
                if runtime.frozen() {
                    yield_owner().await;
                }
                chunk_queue.in_flight.push_back(dispatch(
                    &chunks[next],
                    &chunk_queue.cancelled,
                    &active_chunks,
                    runtime,
                ));
                next += 1;
            }
            if chunk_queue.in_flight.front().unwrap().ready() {
                if runtime.frozen() {
                    yield_owner().await;
                }
                let head = chunk_queue.in_flight.pop_front().unwrap();
                let mut chunk = head.finish().map_err(fault)?;
                runtime.device.include_counters(chunk.counters);
                runtime.resources.include_captures(chunk.captures);
                window.merge_chunk_stats(
                    chunk.admitted,
                    chunk.compute,
                    chunk.recorded,
                    chunk.operation_seals,
                );
                window.publish_chunk(&mut chunk.native, output)?;
                if let Err(error) = chunk.result {
                    return Err(error);
                }
                continue;
            }
            if runtime.frozen() {
                yield_owner().await;
            }
            let can_dispatch_more =
                next < chunks.len() && chunk_queue.in_flight.len() < max_buffered;
            std::future::poll_fn(|cx| {
                if chunk_queue
                    .in_flight
                    .front_mut()
                    .unwrap()
                    .poll_ready(runtime.recording_pool, cx)
                    .is_ready()
                {
                    return std::task::Poll::Ready(());
                }
                if can_dispatch_more {
                    if active_chunks.load(Ordering::Acquire) < max_active {
                        return std::task::Poll::Ready(());
                    }
                    for job in chunk_queue.in_flight.iter().skip(1) {
                        if job.poll_ready_passive(cx).is_ready()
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
}

fn is_parallel_step(
    step: &Step,
    incoming: &Context,
    runtime: &Realization<'_>,
    engine: Option<u8>,
) -> bool {
    match step {
        Step::Draw { draw, local, .. } => {
            if !runtime.scene_enabled {
                return true;
            }
            let operands = LaunchOperands::new(local, incoming, runtime.values);
            let sources = render::DrawSources::new(*draw, &operands);
            matches!(scene_boundary(sources.original(1), true), Ok(false))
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

/// Partition a parallelizable run into ~24-draw chunks without ever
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
                let sources = render::DrawSources::new(*draw, &operands);
                Some((sources.active, sources.condition))
            }
            _ => None,
        };
        if matches!(step_draw, Some((false, _))) {
            continue;
        }
        let step_condition = step_draw.and_then(|(_, condition)| condition);
        if !samples_open
            && chunk_draws >= CHUNK_TARGET_DRAWS
            && (open_condition.is_none()
                || step_condition != open_condition
                || chunk_draws >= CHUNK_MAX_DRAWS)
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
