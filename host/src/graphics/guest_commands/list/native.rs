//! Encode and seal native programs while retaining their exact resource owners.
use super::*;

impl Native {
    pub(super) fn encode_projected(
        &mut self,
        operation: &Launch,
        operands: &LaunchOperands<'_>,
        owner: &mut Realize<'_>,
        pending: &mut Option<nvn::Recording>,
    ) -> Result<(), BootFault> {
        let recording = pending.get_or_insert_with(|| owner.device.begin_recording());
        self.requirements.contextual();
        let kind = match operation {
            Launch::Clear(clear) => {
                self.requirements.modes(owner.modes)?;
                clear.record(operands.graphics(), owner.modes, owner.device, recording)?;
                "clear"
            }
            Launch::Texture(copy) => {
                copy.encode(owner.device, recording, operands.strides())?;
                "texture"
            }
            _ => unreachable!("compiled clear or texture launch"),
        };
        platform::frame_trace::event("nvn_projected_launch", format_args!("kind={kind}"));
        Ok(())
    }

    pub(super) fn after_draw(
        &mut self,
        scene: Option<render::SceneDraw>,
        owner: &Realize<'_>,
        pending: &mut Option<nvn::Recording>,
    ) -> Result<(), BootFault> {
        match scene {
            Some(render::SceneDraw::Before { marker, draw }) => {
                self.flush(owner, pending)?;
                self.point(self.span.programs.len(), &Point::Scene(marker));
                let ready = matches!(draw.pipelines_ready(), Ok(true));
                *pending = Some(draw);
                if !ready {
                    self.flush(owner, pending)?;
                }
            }
            Some(render::SceneDraw::After(marker)) => {
                self.flush(owner, pending)?;
                self.point(self.span.programs.len(), &Point::Scene(marker));
            }
            Some(render::SceneDraw::Deferred { draw, after }) => {
                self.flush_ready(owner.device, pending)?;
                *pending = Some(draw);
                self.flush(owner, pending)?;
                if let Some(marker) = after {
                    self.point(self.span.programs.len(), &Point::Scene(marker));
                }
            }
            None => {}
        }
        Ok(())
    }

    pub(super) fn append(&mut self, child: &Self) -> Result<(), BootFault> {
        self.unstable |= child.unstable;
        let offset = self.span.programs.len();
        for (at, point) in &child.span.points {
            self.point(at + offset, point);
        }
        self.span.programs.extend_from_slice(&child.span.programs);
        self.requirements.include(&child.requirements)
    }

    pub(super) fn point(&mut self, at: usize, point: &Point) {
        if let Point::Scene(marker) = point
            && let crate::graphics::native_scene::Marker::Origin(origin) = &**marker
        {
            self.requirements.mappings(origin.mapping_witnesses());
        }
        if let Point::Engine(engine) = point {
            if self.engine == Some(*engine) {
                return;
            }
            self.engine = Some(*engine);
        }
        self.span.push_point(at, point.clone());
    }

    pub(super) fn flush(
        &mut self,
        owner: &Realize<'_>,
        pending: &mut Option<nvn::Recording>,
    ) -> Result<(), BootFault> {
        self.finish_prefix(pending, |recording| {
            owner
                .device
                .finish_retained(recording, owner.recording_pool)
        })
    }

    pub(super) fn flush_conditional(
        &mut self,
        owner: &Realize<'_>,
        pending: &mut Option<nvn::Recording>,
    ) -> Result<Option<crate::graphics::guest_memory::IssuePlan>, BootFault> {
        let mut plan = None;
        self.finish_prefix(pending, |recording| {
            let (program, projection) = owner.device.finish_conditional(
                recording,
                owner.recording_pool,
                owner.resources,
            )?;
            plan = Some(projection);
            Ok(program)
        })?;
        Ok(plan)
    }

    /// Seal ahead of an actual stage wait or a head without prior dispatch.
    /// Earlier ready metadata needs no recording-pool credit here.
    pub(super) fn flush_ready(
        &mut self,
        device: &crate::graphics::native_backend::Preparation,
        pending: &mut Option<nvn::Recording>,
    ) -> Result<(), BootFault> {
        self.finish_prefix(pending, |recording| device.finish_linkable(recording))
    }

    pub(super) fn flush_predicate_template(
        &mut self,
        device: &crate::graphics::native_backend::Preparation,
        pending: &mut Option<nvn::Recording>,
    ) -> Result<(), BootFault> {
        self.finish_prefix(pending, |recording| {
            device.finish_predicate_template(recording)
        })
    }

    fn finish_prefix(
        &mut self,
        pending: &mut Option<nvn::Recording>,
        finish: impl FnOnce(nvn::Recording) -> Result<nvn::Program, nvn::Error>,
    ) -> Result<(), BootFault> {
        if let Some(pending) = pending.take()
            && pending.native_commands() != 0
        {
            self.requirements.mappings(pending.mapping_witnesses());
            self.span.programs.push(finish(pending).map_err(fault)?);
        }
        Ok(())
    }
}
