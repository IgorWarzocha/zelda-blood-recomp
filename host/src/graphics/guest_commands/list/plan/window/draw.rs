//! One draw owns its preparation receipt and its original failure boundary.
use super::*;

pub(super) struct Captured {
    invocation: render::DrawInvocation,
    stages: [bool; 4],
    packets: guest_shaders::StagePackets,
}

impl Captured {
    pub(super) fn capture(
        site: &render::DrawTemplate,
        draw: Draw,
        operands: &LaunchOperands<'_>,
        owner: &mut Realize<'_>,
        native: &mut Native,
    ) -> Result<Option<Self>, BootFault> {
        native.requirements.contextual();
        native.requirements.modes(owner.modes)?;
        let Some(mut invocation) = owner.render.capture_template(
            site,
            draw,
            operands,
            owner.shaders,
            owner.resources,
            owner.device,
            owner.recording_pool,
        )?
        else {
            return Ok(None);
        };
        let stages = invocation.stages.each_ref().map(Option::is_some);
        let inputs = invocation
            .stages
            .iter_mut()
            .filter_map(Option::take)
            .collect();
        let packets = owner.shaders.stream_invocations(
            owner.device,
            owner.resources,
            inputs,
            owner.recording_pool,
            invocation.capture_error.take(),
        );
        Ok(Some(Self {
            invocation,
            stages,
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
        let Self {
            invocation,
            stages: required,
            mut packets,
        } = self;
        let result = (|| {
            let mut stages = [None, None, None, None];
            for (slot, required) in required.into_iter().enumerate() {
                if required {
                    stages[slot] = Some(
                        packets
                            .next(owner.shaders, owner.device)
                            .expect("one result per admitted stage invocation")?,
                    );
                }
            }
            let recording = pending.get_or_insert_with(|| owner.device.begin_recording());
            let scene = owner.render.record_invocation(
                invocation,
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
        })();
        // A consumer failure cannot detach another admitted stage's accounting.
        let finished = packets.finish(owner.shaders, owner.device);
        result.and(finished)
    }

    pub(super) fn finish(mut self, owner: &mut Realize<'_>) {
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
    pub(super) fn capture(
        site: &render::DrawTemplate,
        draw: Draw,
        operands: &LaunchOperands<'_>,
        test: Condition,
        reference: bool,
        owner: &mut Realize<'_>,
    ) -> Self {
        let mut body = Native::default();
        let draw = match Captured::capture(site, draw, operands, owner, &mut body) {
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
            .and_then(|()| self.body.flush(owner, &mut pending));
        let recorded = admitted && result.is_ok();
        if let Err(error) = result {
            self.body = failure(error);
        }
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
