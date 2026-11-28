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
            Self::Samples(..) | Self::Barrier(..) => None,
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
        let has_work = self
            .pending
            .as_ref()
            .is_some_and(|recording| recording.native_commands() != 0);
        if has_work && output.wants_prefix() {
            self.flush_pending_ready(runtime.device)?;
            self.publish(output)?;
        }
        Ok(())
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
                // A running speculative producer is not a recording cut.
                // Seal only before suspending or at a head that lacked a producer.
                let prefix_ops = if suspending || started.is_some() {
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
                let scene = draw.record(owner, &mut self.native, &mut self.pending)?;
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
                        let (recorded, _) =
                            body.record_fallback(pre_stages, owner, &mut self.native)?;
                        self.recorded += usize::from(recorded);
                    }
                }
            }
            Entry::Dispatch(compute::CapturedDispatch {
                dispatch,
                packets,
                plan,
                argument_probe,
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
                    argument_probe.as_ref(),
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
    ) -> Result<Option<render::SceneDraw>, BootFault> {
        let Self {
            invocation,
            packets,
        } = self;
        let stages = packets.results(owner.shaders, owner.device)?;
        Self::record_invocation(invocation, stages, owner, native, pending)
    }

    fn record_invocation(
        invocation: render::DrawInvocation,
        stages: [Option<Arc<guest_shaders::StagePacket>>; 4],
        owner: &mut Realize<'_>,
        native: &mut Native,
        pending: &mut Option<nvn::Recording>,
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
                    )?
                } else {
                    draw.record(owner, &mut self.body, &mut pending)?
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
