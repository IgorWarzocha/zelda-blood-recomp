//! Encode and seal native programs while retaining their exact resource owners.
use super::*;

impl Native {
    pub(super) fn encode(
        &mut self,
        operation: &Launch,
        context: &Context,
        owner: &mut Realize<'_>,
        pending: &mut Option<nvn::Recording>,
    ) -> Result<(), BootFault> {
        let recording = pending.get_or_insert_with(|| owner.device.begin_recording());
        self.requirements.contextual();
        match operation {
            Launch::Samples(dst) => {
                let samples = owner
                    .samples
                    .ok_or_else(|| fault("NVN samples passed needs precise occlusion queries"))?;
                owner
                    .device
                    .record(recording, |r| match dst {
                        Some(dst) => samples.report(r, dst),
                        None => samples.reset(r),
                    })
                    .map_err(fault)?;
            }
            Launch::Clear(clear) => {
                self.requirements.modes(owner.modes)?;
                clear.record(&context.graphics, owner.modes, owner.device, recording)?;
            }
            Launch::Draw(draw) => {
                self.requirements.modes(owner.modes)?;
                let scene = owner.render.record(
                    *draw,
                    &context.graphics,
                    &context.registers,
                    owner.modes,
                    owner.shaders,
                    owner.resources,
                    owner.device,
                    recording,
                    &mut self.requirements,
                    owner.scene_enabled,
                    owner.samples,
                    owner.recording_pool,
                )?;
                self.after_draw(scene, owner, pending)?;
            }
            Launch::Dispatch(dispatch) => {
                let marker = dispatch.encode(
                    &context.registers,
                    owner.shaders,
                    owner.resources,
                    owner.device,
                    recording,
                    &mut self.requirements,
                    owner.scene_enabled,
                    owner.recording_pool,
                )?;
                if let Some(marker) = marker {
                    self.flush(owner, pending)?;
                    self.point(self.programs.len(), &Point::Scene(marker));
                }
            }
            Launch::Texture(copy) => copy.encode(owner.device, recording, context.strides)?,
        }
        Ok(())
    }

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
                self.point(self.programs.len(), &Point::Scene(marker));
                *pending = Some(draw);
            }
            Some(render::SceneDraw::After(marker)) => {
                self.flush(owner, pending)?;
                self.point(self.programs.len(), &Point::Scene(marker));
            }
            None => {}
        }
        Ok(())
    }

    pub(super) fn append(&mut self, child: &Self) -> Result<(), BootFault> {
        self.unstable |= child.unstable;
        let offset = self.programs.len();
        for (at, point) in &child.points {
            self.point(at + offset, point);
        }
        self.programs.extend_from_slice(&child.programs);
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
        self.points.push((at, point.clone()));
    }

    pub(super) fn flush(
        &mut self,
        owner: &Realize<'_>,
        pending: &mut Option<nvn::Recording>,
    ) -> Result<(), BootFault> {
        if let Some(pending) = pending.take() {
            self.requirements.mappings(pending.mapping_witnesses());
            if matches!(pending.pipelines_ready(), Ok(true)) {
                let source = owner
                    .device
                    .finish_retained(pending, owner.recording_pool)
                    .map_err(fault)?;
                self.programs.push(source);
            } else {
                self.point(
                    self.programs.len(),
                    &Point::Pipeline(Arc::new(Pending::new(pending))),
                );
            }
        }
        Ok(())
    }
}
