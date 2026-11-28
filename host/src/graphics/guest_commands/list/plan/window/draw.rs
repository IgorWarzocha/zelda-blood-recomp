//! One draw owns its preparation receipt and its original failure boundary.
use super::*;

pub(super) struct Captured {
    invocation: render::DrawInvocation,
    packets: guest_shaders::StagePackets,
}

impl Captured {
    pub(super) async fn capture(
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

    pub(super) fn packets(&mut self) -> &mut guest_shaders::StagePackets {
        &mut self.packets
    }

    pub(super) fn record(
        self,
        owner: &mut Realize<'_>,
        native: &mut Native,
        pending: &mut Option<nvn::Recording>,
    ) -> Result<Option<render::SceneDraw>, BootFault> {
        let Self { invocation, packets } = self;
        let stages = packets.results(owner.shaders, owner.device)?;
        Self::record_invocation(invocation, stages, owner, native, pending)
    }

    pub(super) fn record_invocation(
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

    pub(super) fn finish(self, owner: &mut Realize<'_>) {
        let _ = self.packets.finish(owner.shaders, owner.device);
    }
}

pub(super) enum ConditionalOutcome {
    Inlined(bool),
    InlinedAfterScene(Arc<crate::graphics::native_scene::Marker>),
    Fallback(Conditional, Option<[Option<Arc<guest_shaders::StagePacket>>; 4]>),
}

pub(super) struct Conditional {
    test: Condition,
    reference: bool,
    body: Native,
    draw: Option<Captured>,
}

impl Conditional {
    pub(super) async fn capture(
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

    pub(super) fn has_draw(&self) -> bool {
        self.draw.is_some()
    }

    pub(super) fn packets(&mut self) -> Option<&mut guest_shaders::StagePackets> {
        self.draw.as_mut().map(Captured::packets)
    }

    /// Try to record this conditional draw inline into the shared pending
    /// Recording so consecutive sample ops and conditional draws share one Program.
    pub(super) fn try_record_inline(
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

    pub(super) fn record_fallback(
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
                    Captured::record_invocation(draw.invocation, stages, owner, &mut self.body, &mut pending)?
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

    pub(super) fn finish(self, owner: &mut Realize<'_>) {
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
