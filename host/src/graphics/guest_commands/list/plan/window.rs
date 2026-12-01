//! Capture in guest order, admit independent stage work, and publish the
//! ordered prefix before parking on its first unresolved receipt.
use super::*;
use crate::graphics::guest_commands::predicate::Condition;
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct Window {
    pub native: Native,
    pub pending: Option<nvn::Recording>,
    pending_gates: Vec<(std::ops::Range<usize>, Condition)>,
    pending_has_unconditional: bool,
    rates: render::Rates,
    retention: Option<Cursor>,
    entries: VecDeque<Entry>,
    launches: usize,
    admitted: usize,
    recorded: usize,
    compute: usize,
    waits: usize,
    capacity_waits: usize,
    operation_seals: usize,
    peak_launches: usize,
    peak_entries: usize,
}

enum Entry {
    Draw(Captured),
    Conditional(Conditional),
    Dispatch(compute::CapturedDispatch),
    Samples(nvn::Samples, Option<nvn::PhysicalSlice>),
    Timestamp(nvn::PhysicalSlice, bool),
    Barrier(nvn::Barrier, bool),
}

impl Entry {
    fn launch(&self) -> bool {
        match self {
            Self::Draw(_) | Self::Dispatch(_) => true,
            Self::Conditional(body) => body.has_draw(),
            _ => false,
        }
    }

    fn packets(&mut self) -> Option<&mut guest_shaders::StagePackets> {
        match self {
            Self::Draw(draw) => Some(draw.packets()),
            Self::Conditional(body) => body.packets(),
            Self::Dispatch(body) => Some(&mut body.packets),
            Self::Samples(..) | Self::Timestamp(..) | Self::Barrier(..) => None,
        }
    }

    async fn wait_ready(&mut self, records: &nvn::RecordingPool, reservation: Option<usize>) {
        if let Some(packets) = self.packets() {
            packets.wait_ready(records, reservation).await;
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Self::Draw(_) => "draw-stage-packets",
            Self::Conditional(_) => "conditional-stage-packets",
            Self::Dispatch(_) => "dispatch-stage-packet",
            _ => "native",
        }
    }
}

impl Window {
    pub(super) fn new(retain: bool) -> Self {
        let mut window = Self {
            retention: retain.then(Cursor::default),
            ..Default::default()
        };
        if !retain {
            // These proofs are used only to requalify cached list variants;
            // Programs retain the actual per-operation resource owners.
            window.native.requirements.stream();
        }
        window
    }

    pub(super) fn include_child(&mut self, child: &Native) -> Result<(), BootFault> {
        if let Some(cursor) = self.retention.as_mut() {
            self.native.append(child)?;
            cursor.advance(&self.native);
        } else {
            // A streamed child already transferred its native operations to
            // the reservation. Keep its structural result, not another list.
            self.native.engine = child.engine.or(self.native.engine);
            self.native.unstable |= child.unstable;
            self.native.requirements.include(&child.requirements)?;
        }
        Ok(())
    }

    fn push(&mut self, entry: Entry) {
        self.launches += usize::from(entry.launch());
        self.admitted += usize::from(entry.launch());
        self.compute += usize::from(matches!(entry, Entry::Dispatch(_)));
        self.entries.push_back(entry);
        self.peak_launches = self.peak_launches.max(self.launches);
        self.peak_entries = self.peak_entries.max(self.entries.len());
    }

    pub(super) async fn capture_draw(
        &mut self,
        site: &render::DrawTemplate,
        sources: render::DrawSources<'_>,
        operands: &LaunchOperands<'_>,
        condition: Option<Condition>,
        reference: bool,
        runtime: &mut Realization<'_>,
    ) -> Result<(), BootFault> {
        let entry = if let Some(test) = condition {
            Some(Entry::Conditional(
                Conditional::capture(site, sources, operands, test, reference, runtime).await,
            ))
        } else {
            Captured::capture(site, sources, operands, runtime, &mut self.native)
                .await?
                .map(Entry::Draw)
        };
        if let Some(entry) = entry {
            self.push(entry);
        }
        Ok(())
    }

    pub(super) async fn capture_dispatch(
        &mut self,
        site: &compute::Template,
        dispatch: Dispatch,
        operands: &LaunchOperands<'_>,
        runtime: &mut Realization<'_>,
    ) -> Result<(), BootFault> {
        self.native.requirements.contextual();
        let dispatch = site.capture(dispatch, operands, runtime).await?;
        self.push(Entry::Dispatch(dispatch));
        Ok(())
    }

    pub(super) fn samples(
        &mut self,
        samples: nvn::Samples,
        destination: Option<nvn::PhysicalSlice>,
    ) {
        self.native.requirements.contextual();
        self.push(Entry::Samples(samples, destination));
    }

    pub(super) fn timestamp(&mut self, target: nvn::PhysicalSlice, top: bool) {
        self.push(Entry::Timestamp(target, top));
    }

    pub(super) fn barrier(&mut self, barrier: nvn::Barrier, standalone: bool) {
        self.push(Entry::Barrier(barrier, standalone));
    }

    pub(super) fn mark_unconditional(&mut self) {
        self.pending_has_unconditional = true;
    }

    fn flush_pending_with(&mut self, owner: &Realize<'_>) -> Result<(), BootFault> {
        self.pending_has_unconditional = false;
        if let Some(pending) = &mut self.pending {
            pending.join_predicate_pieces().map_err(fault)?;
        }
        if self.pending_gates.is_empty() {
            return self.native.flush(owner, &mut self.pending);
        }
        let gates: Arc<[(std::ops::Range<usize>, Condition)]> =
            std::mem::take(&mut self.pending_gates).into();
        let at = self.native.span.programs.len();
        let input_plan = self.native.flush_conditional(owner, &mut self.pending)?;
        if self.native.span.programs.len() > at {
            self.native.requirements.contextual();
            self.native
                .point(at, &Point::ConditionalBatch { gates, input_plan });
        }
        Ok(())
    }

    fn flush_pending_ready(
        &mut self,
        device: &crate::graphics::native_backend::Preparation,
    ) -> Result<(), BootFault> {
        self.pending_has_unconditional = false;
        if let Some(pending) = &mut self.pending {
            pending.join_predicate_pieces().map_err(fault)?;
        }
        if self.pending_gates.is_empty() {
            return self.native.flush_ready(device, &mut self.pending);
        }
        let gates: Arc<[(std::ops::Range<usize>, Condition)]> =
            std::mem::take(&mut self.pending_gates).into();
        let at = self.native.span.programs.len();
        self.native.flush_ready(device, &mut self.pending)?;
        if self.native.span.programs.len() > at {
            self.native.requirements.contextual();
            self.native.point(
                at,
                &Point::ConditionalBatch {
                    gates,
                    input_plan: None,
                },
            );
        }
        Ok(())
    }

    pub(super) fn seal(&mut self, runtime: &mut Realization<'_>) -> Result<(), BootFault> {
        runtime.run(|owner| self.flush_pending_with(owner))
    }

    pub(super) fn seal_with(&mut self, owner: &Realize<'_>) -> Result<(), BootFault> {
        self.flush_pending_with(owner)
    }

    pub(super) fn retained(&self) -> bool {
        self.retention.is_some()
    }

    pub(super) fn publish_chunk(
        &mut self,
        chunk: &mut Native,
        output: &mut Output<'_>,
    ) -> Result<(), BootFault> {
        if let Some(cursor) = &mut self.retention {
            self.native.append(chunk)?;
            self.native.engine = chunk.engine.or(self.native.engine);
            output.lend_prefix(&self.native, cursor)
        } else {
            self.native.engine = chunk.engine.or(self.native.engine);
            self.native.unstable |= chunk.unstable;
            self.native.requirements.include(&chunk.requirements)?;
            output.move_prefix(chunk)
        }
    }

    pub(super) fn merge_chunk_stats(
        &mut self,
        admitted: usize,
        compute: usize,
        recorded: usize,
        operation_seals: usize,
    ) {
        self.admitted += admitted;
        self.compute += compute;
        self.recorded += recorded;
        self.operation_seals += operation_seals;
    }

    pub(super) fn chunk_stats(&self) -> (usize, usize, usize, usize) {
        (
            self.admitted,
            self.compute,
            self.recorded,
            self.operation_seals,
        )
    }
}

enum PrefetchedStep {
    Draw(Result<Option<render::DrawInvocation>, BootFault>),
    Dispatch(Result<(guest_shaders::StageInvocation, nvn::LaunchPlan), BootFault>),
}

struct ChunkPrefetch<'a> {
    slots: Vec<Option<PrefetchedStep>>,
    warmed: bool,
    shaders: &'a guest_shaders::State,
}

impl<'a> ChunkPrefetch<'a> {
    fn new(shaders: &'a guest_shaders::State) -> Self {
        Self {
            slots: Vec::new(),
            warmed: false,
            shaders,
        }
    }

    fn take(&mut self, index: usize) -> Option<PrefetchedStep> {
        self.slots.get_mut(index).and_then(Option::take)
    }

    /// Pre-capture and promote ALL unresolved cold shader invocations across
    /// the remaining chunk steps BEFORE blocking on the first cold wait, so N
    /// cold shaders compile in one parallel wave across all compiler lanes.
    fn warm_suffix(
        &mut self,
        steps: &[Step],
        start: usize,
        incoming: &Context,
        owner: &mut Realize<'_>,
        cancelled: &std::sync::atomic::AtomicBool,
    ) {
        if self.warmed || start >= steps.len() {
            return;
        }
        self.warmed = true;
        self.slots.resize_with(steps.len(), || None);
        for (idx, step) in steps.iter().enumerate().skip(start) {
            if cancelled.load(std::sync::atomic::Ordering::Acquire) {
                break;
            }
            match step {
                Step::Draw { draw, site, local } => {
                    let operands = LaunchOperands::new(local, incoming, owner.values);
                    let sources = render::DrawSources::new(*draw, &operands);
                    for source in sources.analysis().into_iter().flatten() {
                        if !source.analysis_result_ready() {
                            source.nominate_ordered_analysis();
                            let _ = source.prepared_analysis();
                        }
                    }
                    let capture = site.capture_invocation_inline(
                        sources,
                        &operands,
                        owner.device,
                        owner.resources,
                        owner.render,
                        owner.shaders,
                        owner.recording_pool,
                    );
                    if let Ok(Some(ref invocation)) = capture {
                        owner.shaders.require_invocations(&invocation.stages);
                    }
                    self.slots[idx] = Some(PrefetchedStep::Draw(capture));
                }
                Step::Dispatch {
                    dispatch,
                    site,
                    local,
                } => {
                    let operands = LaunchOperands::new(local, incoming, owner.values);
                    if let Some(source) = operands.source(5)
                        && !source.analysis_result_ready()
                    {
                        source.nominate_ordered_analysis();
                        let _ = source.prepared_analysis();
                    }
                    let capture = site.capture_inline(
                        *dispatch,
                        &operands,
                        owner.device,
                        owner.resources,
                        owner.shaders,
                        owner.recording_pool,
                    );
                    if let Ok((ref invocation, _)) = capture {
                        owner.shaders.require_invocation(invocation);
                    }
                    self.slots[idx] = Some(PrefetchedStep::Dispatch(capture));
                }
                _ => {}
            }
        }
    }
}

impl Drop for ChunkPrefetch<'_> {
    fn drop(&mut self) {
        for slot in self.slots.drain(..) {
            match slot {
                Some(PrefetchedStep::Draw(Ok(Some(mut invocation)))) => {
                    let inputs = std::mem::take(&mut invocation.stages);
                    self.shaders.discard_invocations(inputs);
                }
                Some(PrefetchedStep::Dispatch(Ok((invocation, _)))) => {
                    self.shaders
                        .discard_invocations([Some(invocation), None, None, None]);
                }
                _ => {}
            }
        }
    }
}

impl Window {
    /// Execute a slice of parallelizable steps inline end-to-end on a chunk
    /// worker core. On the warm path this runs directly with zero lookahead;
    /// the instant any step hits a cold shader, all remaining steps in the
    /// chunk are pre-submitted to `artifact_flights` before blocking.
    pub(super) fn execute_chunk_steps(
        &mut self,
        steps: &[Step],
        incoming: &Context,
        owner: &mut Realize<'_>,
        cancelled: &std::sync::atomic::AtomicBool,
    ) -> Result<(), BootFault> {
        let mut prefetch = ChunkPrefetch::new(owner.shaders);
        for (idx, step) in steps.iter().enumerate() {
            if cancelled.load(std::sync::atomic::Ordering::Acquire) {
                break;
            }
            let capacity = nvn::CommandCapacity::current().source_operations;
            if self
                .pending
                .as_ref()
                .is_some_and(|r| r.native_commands() >= capacity)
            {
                self.operation_seals += 1;
                self.flush_pending_with(owner)?;
            }
            match step {
                Step::Draw { draw, site, local } => {
                    let operands = LaunchOperands::new(local, incoming, owner.values);
                    let sources = render::DrawSources::new(*draw, &operands);
                    let prefetched = match prefetch.take(idx) {
                        Some(PrefetchedStep::Draw(capture)) => Some(capture),
                        _ => None,
                    };
                    if prefetched.is_none() {
                        for source in sources.analysis().into_iter().flatten() {
                            if !source.analysis_result_ready() {
                                source.nominate_ordered_analysis();
                                let _ = source.prepared_analysis();
                            }
                        }
                    }
                    if let Some(test) = sources.condition {
                        self.execute_conditional_draw_inline(
                            site,
                            sources,
                            &operands,
                            test,
                            owner,
                            prefetched,
                            |owner| prefetch.warm_suffix(steps, idx + 1, incoming, owner, cancelled),
                        )?;
                    } else {
                        self.execute_draw_inline(
                            site,
                            sources,
                            &operands,
                            owner,
                            prefetched,
                            |owner| prefetch.warm_suffix(steps, idx + 1, incoming, owner, cancelled),
                        )?;
                    }
                }
                Step::Dispatch {
                    dispatch,
                    site,
                    local,
                } => {
                    let (invocation, plan) = match prefetch.take(idx) {
                        Some(PrefetchedStep::Dispatch(capture)) => capture?,
                        _ => {
                            let operands = LaunchOperands::new(local, incoming, owner.values);
                            if let Some(source) = operands.source(5)
                                && !source.analysis_result_ready()
                            {
                                source.nominate_ordered_analysis();
                                let _ = source.prepared_analysis();
                            }
                            site.capture_inline(
                                *dispatch,
                                &operands,
                                owner.device,
                                owner.resources,
                                owner.shaders,
                                owner.recording_pool,
                            )?
                        }
                    };
                    self.native.requirements.contextual();
                    let inputs = [Some(invocation), None, None, None];
                    if guest_shaders::State::has_pending_stage(&inputs) {
                        owner.shaders.require_invocations(&inputs);
                        prefetch.warm_suffix(steps, idx + 1, incoming, owner, cancelled);
                        self.flush_pending_ready(owner.device)?;
                    }
                    let [Some(packet), None, None, None] =
                        owner
                            .shaders
                            .resolve_invocations_inline(owner.device, inputs, None)?
                    else {
                        unreachable!("one stage packet per captured dispatch");
                    };
                    if !self.pending_gates.is_empty() {
                        self.flush_pending_with(owner)?;
                    }
                    let recording = self
                        .pending
                        .get_or_insert_with(|| owner.device.begin_recording());
                    let marker = dispatch.record_prepared(
                        &plan,
                        packet,
                        owner.shaders,
                        owner.device,
                        recording,
                        &mut self.native.requirements,
                        owner.scene_enabled,
                    )?;
                    self.pending_has_unconditional = true;
                    if let Some(marker) = marker {
                        self.flush_pending_with(owner)?;
                        self.native
                            .point(self.native.span.programs.len(), &Point::Scene(marker));
                    }
                    self.admitted += 1;
                    self.compute += 1;
                    self.recorded += 1;
                }
                other => self.execute_non_shader_chunk_step(other, incoming, owner)?,
            }
        }
        Ok(())
    }

    fn execute_non_shader_chunk_step(
        &mut self,
        step: &Step,
        incoming: &Context,
        owner: &mut Realize<'_>,
    ) -> Result<(), BootFault> {
        match step {
            Step::Samples { destination } => {
                let Some(samples) = owner.samples else {
                    return Err(fault("NVN samples passed needs precise occlusion queries"));
                };
                let resolved = destination
                    .map(|at| owner.device.binding(at, 16))
                    .transpose()
                    .map_err(fault)?;
                self.native.requirements.contextual();
                let recording = self
                    .pending
                    .get_or_insert_with(|| owner.device.begin_recording());
                owner
                    .device
                    .record(recording, |r| match &resolved {
                        Some(destination) => samples.report(r, destination),
                        None => samples.reset(r),
                    })
                    .map_err(fault)
            }
            Step::Timestamp { address, top } => {
                let target = owner.device.binding(*address, 16).map_err(fault)?;
                let recording = self
                    .pending
                    .get_or_insert_with(|| owner.device.begin_recording());
                owner
                    .device
                    .record(recording, |r| r.report_timestamp(&target, *top))
                    .map_err(fault)
            }
            Step::Barrier {
                barrier,
                standalone,
            } => {
                if self.pending.is_none() && *standalone {
                    self.native.span.programs.push(
                        owner
                            .device
                            .barrier_program_scoped(*barrier)
                            .map_err(fault)?,
                    );
                } else {
                    self.pending
                        .get_or_insert_with(|| owner.device.begin_recording())
                        .barrier_scoped(*barrier);
                }
                Ok(())
            }
            Step::Native(program) => {
                self.flush_pending_with(owner)?;
                self.native
                    .requirements
                    .mappings(program.mapping_witnesses());
                self.native.span.programs.push(program.clone());
                Ok(())
            }
            Step::Point(point) => {
                if matches!(point, Point::Engine(engine) if self.native.engine == Some(*engine)) {
                    return Ok(());
                }
                self.flush_pending_with(owner)?;
                self.native
                    .point(self.native.span.programs.len(), point);
                Ok(())
            }
            Step::StateBoundary { engine } => {
                debug_assert_eq!(self.native.engine, Some(*engine));
                Ok(())
            }
            Step::Launch {
                source,
                index,
                local,
            } => {
                self.flush_pending_with(owner)?;
                let Part::Launch { operation, .. } = &source[*index] else {
                    unreachable!("compiled non-draw launch")
                };
                let operands = LaunchOperands::new(local, incoming, owner.values);
                super::execute::encode_other(
                    operation,
                    &operands,
                    owner,
                    &mut self.native,
                    &mut self.pending,
                )?;
                if self.pending.is_some() {
                    self.pending_has_unconditional = true;
                }
                Ok(())
            }
            Step::Draw { .. } | Step::Dispatch { .. } | Step::Call { .. } => {
                unreachable!("non-shader chunk step")
            }
        }
    }

    fn execute_draw_inline(
        &mut self,
        site: &render::DrawTemplate,
        sources: render::DrawSources<'_>,
        operands: &LaunchOperands<'_>,
        owner: &mut Realize<'_>,
        prefetched: Option<Result<Option<render::DrawInvocation>, BootFault>>,
        warm_suffix: impl FnOnce(&mut Realize<'_>),
    ) -> Result<(), BootFault> {
        self.native.requirements.contextual();
        if let Err(error) = self.native.requirements.modes(owner.modes) {
            if let Some(Ok(Some(mut invocation))) = prefetched {
                let inputs = std::mem::take(&mut invocation.stages);
                owner.shaders.discard_invocations(inputs);
            }
            return Err(error);
        }
        let capture = match prefetched {
            Some(capture) => capture,
            None => site.capture_invocation_inline(
                sources,
                operands,
                owner.device,
                owner.resources,
                owner.render,
                owner.shaders,
                owner.recording_pool,
            ),
        };
        let Some(mut invocation) = capture? else {
            return Ok(());
        };
        let inputs = std::mem::take(&mut invocation.stages);
        let tail_fault = invocation.capture_error.take();
        if guest_shaders::State::has_pending_stage(&inputs) {
            owner.shaders.require_invocations(&inputs);
            warm_suffix(owner);
            self.flush_pending_ready(owner.device)?;
        }
        let stages =
            owner
                .shaders
                .resolve_invocations_inline(owner.device, inputs, tail_fault)?;
        if !self.pending_gates.is_empty() {
            self.flush_pending_with(owner)?;
        }
        let scene = Captured::record_invocation(
            invocation,
            stages,
            owner,
            &mut self.native,
            &mut self.pending,
            &mut self.rates,
        )?;
        if self.pending.is_some() {
            self.pending_has_unconditional = true;
        }
        if let Some(scene) = scene {
            match scene {
                render::SceneDraw::After(marker) => {
                    self.flush_pending_with(owner)?;
                    self.native
                        .point(self.native.span.programs.len(), &Point::Scene(marker));
                }
                other => {
                    self.flush_pending_with(owner)?;
                    self.native
                        .after_draw(Some(other), owner, &mut self.pending)?;
                }
            }
        }
        self.admitted += 1;
        self.recorded += 1;
        Ok(())
    }

    fn execute_conditional_draw_inline(
        &mut self,
        site: &render::DrawTemplate,
        sources: render::DrawSources<'_>,
        operands: &LaunchOperands<'_>,
        test: Condition,
        owner: &mut Realize<'_>,
        prefetched: Option<Result<Option<render::DrawInvocation>, BootFault>>,
        warm_suffix: impl FnOnce(&mut Realize<'_>),
    ) -> Result<(), BootFault> {
        let mut body = Native::default();
        body.requirements.contextual();
        let capture = match body.requirements.modes(owner.modes) {
            Err(error) => {
                if let Some(Ok(Some(mut invocation))) = prefetched {
                    let inputs = std::mem::take(&mut invocation.stages);
                    owner.shaders.discard_invocations(inputs);
                }
                Err(error)
            }
            Ok(()) => match prefetched {
                Some(capture) => capture,
                None => site.capture_invocation_inline(
                    sources,
                    operands,
                    owner.device,
                    owner.resources,
                    owner.render,
                    owner.shaders,
                    owner.recording_pool,
                ),
            },
        };
        let (invocation, stages) = match capture {
            Ok(Some(mut invocation)) => {
                let inputs = std::mem::take(&mut invocation.stages);
                let tail_fault = invocation.capture_error.take();
                if guest_shaders::State::has_pending_stage(&inputs) {
                    owner.shaders.require_invocations(&inputs);
                    warm_suffix(owner);
                    self.flush_pending_ready(owner.device)?;
                }
                match owner
                    .shaders
                    .resolve_invocations_inline(owner.device, inputs, tail_fault)
                {
                    Ok(stages) => (Some(invocation), Some(stages)),
                    Err(error) => {
                        body = failure(error);
                        (None, None)
                    }
                }
            }
            Ok(None) => (None, None),
            Err(error) => {
                body = failure(error);
                (None, None)
            }
        };
        if self.pending_gates.is_empty() && self.pending_has_unconditional {
            self.flush_pending_with(owner)?;
        }
        if let (Some(invocation), Some(stages)) = (invocation, stages) {
            self.admitted += 1;
            if owner.device.caps().conditional_rendering
                && body.span.programs.is_empty()
                && body.span.points.is_empty()
                && invocation.can_inline_conditional(&stages, owner.scene_enabled)
            {
                let recording = self
                    .pending
                    .get_or_insert_with(|| owner.device.begin_recording());
                recording.cut_predicate_piece();
                let start = recording.native_commands();
                match owner.render.record_invocation(
                    invocation,
                    stages,
                    owner.modes,
                    owner.resources,
                    owner.device,
                    recording,
                    &mut self.native.requirements,
                    owner.scene_enabled,
                    owner.samples,
                    &mut self.rates,
                ) {
                    Ok(None) => {
                        let end = recording.native_commands();
                        if end > start {
                            recording.cut_predicate_piece();
                            self.pending_gates.push((start..end, test));
                        }
                        self.native.requirements.include(&body.requirements)?;
                        self.native.requirements.contextual();
                        self.recorded += 1;
                        return Ok(());
                    }
                    Ok(Some(render::SceneDraw::After(marker))) => {
                        let end = recording.native_commands();
                        if end > start {
                            recording.cut_predicate_piece();
                            self.pending_gates.push((start..end, test));
                        }
                        self.native.requirements.include(&body.requirements)?;
                        self.native.requirements.contextual();
                        self.flush_pending_with(owner)?;
                        self.native
                            .point(self.native.span.programs.len(), &Point::Scene(marker));
                        self.recorded += 1;
                        return Ok(());
                    }
                    Ok(Some(scene)) => {
                        let mut local_pending = None;
                        let result = body
                            .after_draw(Some(scene), owner, &mut local_pending)
                            .and_then(|()| {
                                if body.span.programs.is_empty() && body.span.points.is_empty() {
                                    body.flush_conditional(owner, &mut local_pending)
                                } else {
                                    body.flush(owner, &mut local_pending).map(|()| None)
                                }
                            });
                        if let Err(error) = result {
                            body = failure(error);
                        }
                        self.flush_pending_with(owner)?;
                        let conditional = Conditional {
                            test,
                            reference: false,
                            body,
                            draw: None,
                        };
                        let (recorded, _) = conditional.record_fallback(
                            None,
                            owner,
                            &mut self.native,
                            &mut self.rates,
                        )?;
                        self.recorded += usize::from(recorded);
                        return Ok(());
                    }
                    Err(error) => {
                        body = failure(error);
                        self.flush_pending_with(owner)?;
                        let conditional = Conditional {
                            test,
                            reference: false,
                            body,
                            draw: None,
                        };
                        let (recorded, _) = conditional.record_fallback(
                            None,
                            owner,
                            &mut self.native,
                            &mut self.rates,
                        )?;
                        self.recorded += usize::from(recorded);
                        return Ok(());
                    }
                }
            }
            self.flush_pending_with(owner)?;
            let conditional = Conditional {
                test,
                reference: false,
                body,
                draw: Some(Captured {
                    invocation,
                    packets: guest_shaders::StagePackets::empty(),
                }),
            };
            let (recorded, _) = conditional.record_fallback(
                Some(stages),
                owner,
                &mut self.native,
                &mut self.rates,
            )?;
            self.recorded += usize::from(recorded);
            return Ok(());
        }
        self.flush_pending_with(owner)?;
        let conditional = Conditional {
            test,
            reference: false,
            body,
            draw: None,
        };
        let (recorded, _) =
            conditional.record_fallback(None, owner, &mut self.native, &mut self.rates)?;
        self.recorded += usize::from(recorded);
        Ok(())
    }

    pub(super) fn publish(&mut self, output: &mut Output<'_>) -> Result<(), BootFault> {
        if let Some(cursor) = &mut self.retention {
            output.lend_prefix(&self.native, cursor)
        } else {
            output.move_prefix(&mut self.native)
        }
    }

    pub(super) fn publish_demand(
        &mut self,
        runtime: &mut Realization<'_>,
        output: &mut Output<'_>,
    ) -> Result<(), BootFault> {
        let capacity = nvn::CommandCapacity::current().source_operations;
        let full = self
            .pending
            .as_ref()
            .is_some_and(|recording| recording.native_commands() >= capacity);
        if full && output.wants_prefix() {
            self.flush_pending_ready(runtime.device)?;
        }
        self.publish(output)
    }

    pub(super) async fn advance(
        &mut self,
        runtime: &mut Realization<'_>,
        output: &mut Output<'_>,
        drain: bool,
    ) -> Result<(), BootFault> {
        let capacity = nvn::CommandCapacity::current();
        loop {
            if self
                .pending
                .as_ref()
                .is_some_and(|r| r.native_commands() >= capacity.source_operations)
            {
                self.operation_seals += 1;
                self.seal(runtime)?;
            }
            let full = self.launches >= capacity.launch_window
                || self.entries.len() >= capacity.entry_window;
            let Some(head) = self.entries.front_mut() else {
                break;
            };
            if runtime.frozen() {
                yield_owner().await;
            }
            if !head
                .packets()
                .is_none_or(guest_shaders::StagePackets::ready)
            {
                let kind = head.kind();
                let started = head
                    .packets()
                    .and_then(|packets| packets.require_head(runtime.recording_pool));
                let suspending = drain || full;
                // Only seal when actually suspending at a drain/window boundary;
                // never split a small recording just because a head job started.
                let prefix_ops = if suspending {
                    self.pending
                        .as_ref()
                        .map_or(0, nvn::Recording::native_commands)
                } else {
                    0
                };
                if prefix_ops != 0 {
                    self.flush_pending_ready(runtime.device)?;
                }
                self.publish(output)?;
                if let Some(serial) = started {
                    platform::frame_trace::event(
                        "nvn_realization_head",
                        format_args!(
                            "queue_identity={} reservation={} serial={serial} reason={kind} cut={drain} full={full} prefix_ops={prefix_ops} pending_entries={}",
                            runtime.queue,
                            runtime.reservation,
                            self.entries.len(),
                        ),
                    );
                }
                // Keep discovering the suffix instead of waiting for this receipt.
                if !suspending {
                    return Ok(());
                }
                self.waits += 1;
                self.capacity_waits += usize::from(!drain);
                let _wait = platform::frame_trace::Span::begin(
                    "nvn_realization_wait",
                    format_args!(
                        "queue_identity={} reservation={} reason={kind} cut={drain} prefix_ops={prefix_ops} pending_entries={}",
                        runtime.queue,
                        runtime.reservation,
                        self.entries.len()
                    ),
                );
                self.entries
                    .front_mut()
                    .unwrap()
                    .wait_ready(runtime.recording_pool, runtime.wait_reservation())
                    .await;
            }
            self.publish(output)?;
            let head = self.entries.pop_front().unwrap();
            self.launches -= usize::from(head.launch());
            runtime.run(|owner| self.record(head, owner))?;
        }
        self.publish(output)
    }

    fn record(&mut self, entry: Entry, owner: &mut Realize<'_>) -> Result<(), BootFault> {
        match entry {
            Entry::Draw(draw) => {
                if !self.pending_gates.is_empty() {
                    self.flush_pending_with(owner)?;
                }
                let scene =
                    draw.record(owner, &mut self.native, &mut self.pending, &mut self.rates)?;
                if self.pending.is_some() {
                    self.pending_has_unconditional = true;
                }
                if let Some(scene) = scene {
                    match scene {
                        render::SceneDraw::After(marker) => {
                            self.flush_pending_with(owner)?;
                            self.native
                                .point(self.native.span.programs.len(), &Point::Scene(marker));
                        }
                        other => {
                            self.flush_pending_with(owner)?;
                            self.native
                                .after_draw(Some(other), owner, &mut self.pending)?;
                        }
                    }
                }
                self.recorded += 1;
            }
            Entry::Conditional(body) => {
                if self.pending_gates.is_empty() && self.pending_has_unconditional {
                    self.flush_pending_with(owner)?;
                }
                match body.try_record_inline(
                    owner,
                    &mut self.native,
                    &mut self.pending,
                    &mut self.pending_gates,
                    &mut self.rates,
                )? {
                    ConditionalOutcome::Inlined(recorded) => {
                        self.recorded += usize::from(recorded);
                    }
                    ConditionalOutcome::InlinedAfterScene(marker) => {
                        self.flush_pending_with(owner)?;
                        self.native
                            .point(self.native.span.programs.len(), &Point::Scene(marker));
                        self.recorded += 1;
                    }
                    ConditionalOutcome::Fallback(body, pre_stages) => {
                        self.flush_pending_with(owner)?;
                        let (recorded, _) = body.record_fallback(
                            pre_stages,
                            owner,
                            &mut self.native,
                            &mut self.rates,
                        )?;
                        self.recorded += usize::from(recorded);
                    }
                }
            }
            Entry::Dispatch(compute::CapturedDispatch {
                dispatch,
                packets,
                plan,
            }) => {
                if !self.pending_gates.is_empty() {
                    self.flush_pending_with(owner)?;
                }
                // Only StagePacket preparation moved ahead. Binding the live
                // indirect slice, driver words and dispatch stay at this cut.
                let [Some(packet), None, None, None] =
                    packets.results(owner.shaders, owner.device)?
                else {
                    unreachable!("one stage packet per captured dispatch");
                };
                let recording = self
                    .pending
                    .get_or_insert_with(|| owner.device.begin_recording());
                let marker = dispatch.record_prepared(
                    &plan,
                    packet,
                    owner.shaders,
                    owner.device,
                    recording,
                    &mut self.native.requirements,
                    owner.scene_enabled,
                )?;
                self.pending_has_unconditional = true;
                if let Some(marker) = marker {
                    self.flush_pending_with(owner)?;
                    self.native
                        .point(self.native.span.programs.len(), &Point::Scene(marker));
                }
                self.recorded += 1;
            }
            Entry::Samples(samples, destination) => {
                let recording = self
                    .pending
                    .get_or_insert_with(|| owner.device.begin_recording());
                owner
                    .device
                    .record(recording, |r| match &destination {
                        Some(destination) => samples.report(r, destination),
                        None => samples.reset(r),
                    })
                    .map_err(fault)?;
            }
            Entry::Timestamp(target, top) => {
                let recording = self
                    .pending
                    .get_or_insert_with(|| owner.device.begin_recording());
                owner
                    .device
                    .record(recording, |r| r.report_timestamp(&target, top))
                    .map_err(fault)?;
            }
            Entry::Barrier(barrier, standalone) => {
                if self.pending.is_none() && standalone {
                    self.native.span.programs.push(
                        owner
                            .device
                            .barrier_program_scoped(barrier)
                            .map_err(fault)?,
                    );
                } else {
                    self.pending
                        .get_or_insert_with(|| owner.device.begin_recording())
                        .barrier_scoped(barrier);
                }
            }
        }
        Ok(())
    }

    pub(super) async fn finish_unrecorded(&mut self, runtime: &mut Realization<'_>) {
        while let Some(mut entry) = self.entries.pop_front() {
            if runtime.frozen() {
                yield_owner().await;
            }
            entry
                .wait_ready(runtime.recording_pool, runtime.wait_reservation())
                .await;
            runtime.run(|owner| match entry {
                Entry::Draw(draw) => draw.finish(owner),
                Entry::Conditional(body) => body.finish(owner),
                Entry::Dispatch(body) => {
                    let _ = body.packets.finish(owner.shaders, owner.device);
                }
                _ => {}
            });
        }
    }

    pub(super) fn report(&self, queue: u32) {
        if self.admitted != 0 {
            platform::frame_trace::event(
                "nvn_command_window",
                format_args!(
                    "queue_identity={queue} admitted={} compute={} recorded={} waits={} capacity_waits={} operation_seals={} peak_launches={} peak_entries={} peak_entry_slot_bytes={}",
                    self.admitted,
                    self.compute,
                    self.recorded,
                    self.waits,
                    self.capacity_waits,
                    self.operation_seals,
                    self.peak_launches,
                    self.peak_entries,
                    self.entries.capacity() * std::mem::size_of::<Entry>(),
                ),
            );
        }
    }
}

/// One draw owns its preparation receipt and its original failure boundary.
struct Captured {
    invocation: render::DrawInvocation,
    packets: guest_shaders::StagePackets,
}

impl Captured {
    async fn capture(
        site: &render::DrawTemplate,
        sources: render::DrawSources<'_>,
        operands: &LaunchOperands<'_>,
        runtime: &mut Realization<'_>,
        native: &mut Native,
    ) -> Result<Option<Self>, BootFault> {
        native.requirements.contextual();
        native.requirements.modes(runtime.modes)?;
        let Some(mut invocation) = site.capture_invocation(sources, operands, runtime).await?
        else {
            return Ok(None);
        };
        let inputs = std::mem::take(&mut invocation.stages);
        let packets = runtime.run(|owner| {
            owner.shaders.stream_invocations(
                owner.device,
                inputs,
                owner.recording_pool,
                invocation.capture_error.take(),
            )
        });
        Ok(Some(Self {
            invocation,
            packets,
        }))
    }

    fn packets(&mut self) -> &mut guest_shaders::StagePackets {
        &mut self.packets
    }

    fn record(
        self,
        owner: &mut Realize<'_>,
        native: &mut Native,
        pending: &mut Option<nvn::Recording>,
        rates: &mut render::Rates,
    ) -> Result<Option<render::SceneDraw>, BootFault> {
        let Self {
            invocation,
            packets,
        } = self;
        let stages = packets.results(owner.shaders, owner.device)?;
        Self::record_invocation(invocation, stages, owner, native, pending, rates)
    }

    fn record_invocation(
        invocation: render::DrawInvocation,
        stages: [Option<Arc<guest_shaders::StagePacket>>; 4],
        owner: &mut Realize<'_>,
        native: &mut Native,
        pending: &mut Option<nvn::Recording>,
        rates: &mut render::Rates,
    ) -> Result<Option<render::SceneDraw>, BootFault> {
        let recording = pending.get_or_insert_with(|| owner.device.begin_recording());
        owner.render.record_invocation(
            invocation,
            stages,
            owner.modes,
            owner.resources,
            owner.device,
            recording,
            &mut native.requirements,
            owner.scene_enabled,
            owner.samples,
            rates,
        )
    }

    fn finish(self, owner: &mut Realize<'_>) {
        let _ = self.packets.finish(owner.shaders, owner.device);
    }
}

enum ConditionalOutcome {
    Inlined(bool),
    InlinedAfterScene(Arc<crate::graphics::native_scene::Marker>),
    Fallback(
        Conditional,
        Option<[Option<Arc<guest_shaders::StagePacket>>; 4]>,
    ),
}

struct Conditional {
    test: Condition,
    reference: bool,
    body: Native,
    draw: Option<Captured>,
}

impl Conditional {
    async fn capture(
        site: &render::DrawTemplate,
        sources: render::DrawSources<'_>,
        operands: &LaunchOperands<'_>,
        test: Condition,
        reference: bool,
        runtime: &mut Realization<'_>,
    ) -> Self {
        let mut body = Native::default();
        let draw = match Captured::capture(site, sources, operands, runtime, &mut body).await {
            Ok(draw) => draw,
            Err(error) => {
                body = failure(error);
                None
            }
        };
        Self {
            test,
            reference,
            body,
            draw,
        }
    }

    fn has_draw(&self) -> bool {
        self.draw.is_some()
    }

    fn packets(&mut self) -> Option<&mut guest_shaders::StagePackets> {
        self.draw.as_mut().map(Captured::packets)
    }

    /// Try to record this conditional draw inline into the shared pending
    /// Recording so consecutive sample ops and conditional draws share one Program.
    fn try_record_inline(
        mut self,
        owner: &mut Realize<'_>,
        native: &mut Native,
        pending: &mut Option<nvn::Recording>,
        gates: &mut Vec<(std::ops::Range<usize>, Condition)>,
        rates: &mut render::Rates,
    ) -> Result<ConditionalOutcome, BootFault> {
        if self.reference
            || !owner.device.caps().conditional_rendering
            || !self.body.span.programs.is_empty()
            || !self.body.span.points.is_empty()
        {
            return Ok(ConditionalOutcome::Fallback(self, None));
        }
        let Some(draw) = self.draw.take() else {
            return Ok(ConditionalOutcome::Fallback(self, None));
        };
        let stages = match draw.packets.results(owner.shaders, owner.device) {
            Ok(stages) => stages,
            Err(error) => {
                self.body = failure(error);
                return Ok(ConditionalOutcome::Fallback(self, None));
            }
        };
        if !draw
            .invocation
            .can_inline_conditional(&stages, owner.scene_enabled)
        {
            self.draw = Some(Captured {
                invocation: draw.invocation,
                packets: guest_shaders::StagePackets::empty(),
            });
            return Ok(ConditionalOutcome::Fallback(self, Some(stages)));
        }
        let recording = pending.get_or_insert_with(|| owner.device.begin_recording());
        recording.cut_predicate_piece();
        let start = recording.native_commands();
        match owner.render.record_invocation(
            draw.invocation,
            stages,
            owner.modes,
            owner.resources,
            owner.device,
            recording,
            &mut native.requirements,
            owner.scene_enabled,
            owner.samples,
            rates,
        ) {
            Ok(None) => {
                let end = recording.native_commands();
                if end > start {
                    recording.cut_predicate_piece();
                    gates.push((start..end, self.test));
                }
                native.requirements.include(&self.body.requirements)?;
                native.requirements.contextual();
                Ok(ConditionalOutcome::Inlined(true))
            }
            Ok(Some(render::SceneDraw::After(marker))) => {
                let end = recording.native_commands();
                if end > start {
                    recording.cut_predicate_piece();
                    gates.push((start..end, self.test));
                }
                native.requirements.include(&self.body.requirements)?;
                native.requirements.contextual();
                Ok(ConditionalOutcome::InlinedAfterScene(marker))
            }
            Ok(Some(scene)) => {
                // Before/Deferred recorded into a separate split Recording;
                // `pending` was untouched. Finish this single draw on its fallback path.
                let mut local_pending = None;
                let result = self
                    .body
                    .after_draw(Some(scene), owner, &mut local_pending)
                    .and_then(|()| {
                        if self.body.span.programs.is_empty() && self.body.span.points.is_empty() {
                            self.body.flush_conditional(owner, &mut local_pending)
                        } else {
                            self.body.flush(owner, &mut local_pending).map(|()| None)
                        }
                    });
                if let Err(error) = result {
                    self.body = failure(error);
                }
                Ok(ConditionalOutcome::Fallback(self, None))
            }
            Err(error) => {
                self.body = failure(error);
                Ok(ConditionalOutcome::Fallback(self, None))
            }
        }
    }

    fn record_fallback(
        mut self,
        pre_stages: Option<[Option<Arc<guest_shaders::StagePacket>>; 4]>,
        owner: &mut Realize<'_>,
        native: &mut Native,
        rates: &mut render::Rates,
    ) -> Result<(bool, bool), BootFault> {
        let admitted = self.draw.is_some() || !self.body.span.programs.is_empty();
        let mut pending = None;
        let result = self
            .draw
            .take()
            .map_or(Ok(()), |draw| {
                let scene = if let Some(stages) = pre_stages {
                    Captured::record_invocation(
                        draw.invocation,
                        stages,
                        owner,
                        &mut self.body,
                        &mut pending,
                        rates,
                    )?
                } else {
                    draw.record(owner, &mut self.body, &mut pending, rates)?
                };
                self.body.after_draw(scene, owner, &mut pending)
            })
            .and_then(|()| {
                if !self.reference
                    && owner.device.caps().conditional_rendering
                    && self.body.span.programs.is_empty()
                    && self.body.span.points.is_empty()
                {
                    self.body.flush_conditional(owner, &mut pending)
                } else {
                    self.body.flush(owner, &mut pending).map(|()| None)
                }
            });
        let recorded = admitted && result.is_ok();
        let input_plan = match result {
            Ok(plan) => plan,
            Err(error) => {
                self.body = failure(error);
                None
            }
        };
        let failed = self.body.unstable;
        // The complete body and its exact failure remain behind this condition.
        // No part of it is published before its point/count boundary is known.
        native.requirements.contextual();
        native.point(
            native.span.programs.len(),
            &Point::Conditional {
                test: self.test,
                programs: self.body.span.programs.len(),
                points: self.body.span.points.len(),
                scene_window_reference: self.reference,
                input_plan,
            },
        );
        native.append(&self.body)?;
        Ok((recorded, failed))
    }

    fn finish(self, owner: &mut Realize<'_>) {
        if let Some(draw) = self.draw {
            draw.finish(owner);
        }
    }
}

fn failure(error: BootFault) -> Native {
    let mut body = Native::default();
    body.unstable = true;
    body.point(0, &Point::Failure(Arc::new(error)));
    body
}
