//! One draw owns its preparation receipt and its original failure boundary.
use super::*;

pub(super) struct Captured {
    invocation: render::DrawInvocation,
    packets: guest_shaders::StagePackets,
}

impl Captured {
    pub(super) async fn capture(
        site: &render::DrawTemplate,
        draw: Draw,
        operands: &LaunchOperands<'_>,
        runtime: &mut Realization<'_>,
        native: &mut Native,
    ) -> Result<Option<Self>, BootFault> {
        native.requirements.contextual();
        native.requirements.modes(runtime.modes)?;
        let Some(mut invocation) = site.capture_invocation(draw, operands, runtime).await? else {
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

    pub(super) fn ready(&mut self) -> bool {
        self.packets.ready()
    }

    pub(super) async fn wait_ready(
        &mut self,
        records: &nvn::RecordingPool,
        reservation: Option<usize>,
    ) {
        self.packets.wait_ready(records, reservation).await;
    }

    pub(super) fn record(
        self,
        owner: &mut Realize<'_>,
        native: &mut Native,
        pending: &mut Option<nvn::Recording>,
    ) -> Result<(), BootFault> {
        let stages = self.packets.results(owner.shaders, owner.device)?;
        let recording = pending.get_or_insert_with(|| owner.device.begin_recording());
        let scene = owner.render.record_invocation(
            self.invocation,
            stages,
            owner.modes,
            owner.resources,
            owner.device,
            recording,
            &mut native.requirements,
            owner.scene_enabled,
            owner.samples,
        )?;
        native.after_draw(scene, owner, pending)
    }

    pub(super) fn finish(self, owner: &mut Realize<'_>) {
        let _ = self.packets.finish(owner.shaders, owner.device);
    }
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
        draw: Draw,
        operands: &LaunchOperands<'_>,
        test: Condition,
        reference: bool,
        runtime: &mut Realization<'_>,
    ) -> Self {
        let mut body = Native::default();
        let draw = match Captured::capture(site, draw, operands, runtime, &mut body).await {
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

    pub(super) fn ready(&mut self) -> bool {
        self.draw.as_mut().is_none_or(Captured::ready)
    }

    pub(super) async fn wait_ready(
        &mut self,
        records: &nvn::RecordingPool,
        reservation: Option<usize>,
    ) {
        if let Some(draw) = self.draw.as_mut() {
            draw.wait_ready(records, reservation).await;
        }
    }

    pub(super) fn record(
        mut self,
        owner: &mut Realize<'_>,
        native: &mut Native,
    ) -> Result<(bool, bool), BootFault> {
        let admitted = self.draw.is_some();
        let mut pending = None;
        let result = self
            .draw
            .take()
            .map_or(Ok(()), |draw| {
                draw.record(owner, &mut self.body, &mut pending)
            })
            .and_then(|()| {
                if !self.reference
                    && owner.device.caps().conditional_rendering
                    && self.body.programs.is_empty()
                    && self.body.points.is_empty()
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
            native.programs.len(),
            &Point::Conditional {
                test: self.test,
                programs: self.body.programs.len(),
                points: self.body.points.len(),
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
